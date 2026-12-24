//! Encrypted connections for the PostgreSQL adapter, on the TLS library the program uses anyway.

use anyhow::{Context as _, Result, bail};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, aws_lc_rs, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime, pem::PemObject};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use sha2::Digest;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_postgres::config::{Host, SslMode, SslNegotiation};
use tokio_postgres::tls::{ChannelBinding, MakeTlsConnect, TlsConnect};

/// How much of the encryption is asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tls {
    Off,
    /// Encrypted if the server offers it, as libpq does by default.
    Prefer,
    /// Encrypted, whoever the server is.
    Unverified,
    Verify,
}

impl Tls {
    /// What a reader of the source should know.
    pub fn warning(self, local: bool) -> Option<&'static str> {
        match self {
            _ if local => None,
            Tls::Off => Some("The connection is not encrypted. Set Encryption to \"On, check the certificate\"."),
            Tls::Prefer => Some("The connection is encrypted only if the server offers it, and its certificate is not checked. Set Encryption to \"On, check the certificate\"."),
            Tls::Unverified => Some("The connection is encrypted, but the server's certificate is not checked. Set Encryption to \"On, check the certificate\"."),
            Tls::Verify => None,
        }
    }
}

/// Takes `sslmode` and `sslrootcert` out of a connection URL. The driver knows only some of the
/// values that libpq has.
pub fn from_url(url: &str) -> Result<(String, Option<Tls>, Option<String>)> {
    let Some((front, query)) = url.split_once('?').filter(|_| url.starts_with("postgres://") || url.starts_with("postgresql://")) else {
        return Ok((url.to_string(), None, None));
    };
    let (mut tls, mut ca, mut rest) = (None, None, vec![]);
    for pair in query.split('&') {
        match pair.split_once('=') {
            Some(("sslmode", mode)) => {
                tls = Some(match mode {
                    "disable" => Tls::Off,
                    "allow" | "prefer" => Tls::Prefer,
                    "require" => Tls::Unverified,
                    "verify-ca" | "verify-full" => Tls::Verify,
                    other => bail!("sslmode is disable, prefer, require or verify-full, not \"{other}\""),
                })
            }
            Some(("sslrootcert", "system")) => tls = Some(Tls::Verify),
            Some(("sslrootcert", file)) => ca = Some(invariant_core::vocab::dec(file)),
            _ => rest.push(pair),
        }
    }
    Ok((if rest.is_empty() { front.to_string() } else { format!("{front}?{}", rest.join("&")) }, tls, ca))
}

/// How far away the database is, as its host name tells.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reach {
    /// This machine.
    Here,
    /// A name without a dot, such as another container. No public authority certifies those.
    Nearby,
    Far,
}

pub fn reach(pg: &tokio_postgres::Config) -> Reach {
    let of = |h: &str| match h.parse::<std::net::IpAddr>() {
        Ok(ip) => {
            if ip.is_loopback() {
                Reach::Here
            } else {
                Reach::Far
            }
        }
        Err(_) if h.eq_ignore_ascii_case("localhost") => Reach::Here,
        Err(_) => {
            if h.contains('.') {
                Reach::Far
            } else {
                Reach::Nearby
            }
        }
    };
    let hosts: Vec<Reach> = if pg.get_hostaddrs().is_empty() {
        pg.get_hosts()
            .iter()
            .map(|h| match h {
                Host::Tcp(h) => of(h),
                #[cfg(unix)]
                Host::Unix(_) => Reach::Here,
            })
            .collect()
    } else {
        pg.get_hostaddrs().iter().map(|ip| of(&ip.to_string())).collect()
    };
    [Reach::Far, Reach::Nearby].into_iter().find(|r| hosts.contains(r)).unwrap_or(Reach::Here)
}

/// Sets the driver up and returns what makes its connections.
pub fn connector(pg: &mut tokio_postgres::Config, tls: Tls, ca: Option<&str>) -> Result<Connector> {
    pg.ssl_mode(match tls {
        Tls::Off => SslMode::Disable,
        Tls::Prefer => SslMode::Prefer,
        Tls::Unverified | Tls::Verify => SslMode::Require,
    });
    let provider = Arc::new(aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions()?;
    let mut config = if tls == Tls::Verify {
        let mut roots = RootCertStore::empty();
        match ca {
            Some(file) => {
                for cert in CertificateDer::pem_file_iter(file).map_err(|e| anyhow::anyhow!("cannot read the CA certificate {file}: {e}"))? {
                    roots.add(cert.map_err(|e| anyhow::anyhow!("{file} is not a certificate in PEM form: {e}"))?).with_context(|| format!("{file} is not a CA certificate"))?;
                }
                if roots.is_empty() {
                    bail!("{file} holds no certificate");
                }
            }
            None => roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
        }
        config.with_root_certificates(roots).with_no_client_auth()
    } else {
        config.dangerous().with_custom_certificate_verifier(Arc::new(Anyone(provider))).with_no_client_auth()
    };
    if pg.get_ssl_negotiation() == SslNegotiation::Direct {
        config.alpn_protocols = vec![b"postgresql".to_vec()];
    }
    Ok(Connector(Arc::new(config)))
}

/// What a failed connection may need.
pub fn hint(error: &str) -> &'static str {
    match () {
        _ if error.contains("invalid peer certificate") => {
            ". The server's certificate is not signed by a public authority or not made for this host name: enter the file of its CA certificate, or set Encryption to \"On, accept any certificate\""
        }
        _ if error.contains("server does not support TLS") => ". The server offers no encryption: set Encryption to \"Off\" if the network between is trusted",
        _ => "",
    }
}

#[derive(Clone)]
pub struct Connector(Arc<ClientConfig>);

pub struct Handshake(Arc<ClientConfig>, ServerName<'static>);

pub struct Stream<S>(tokio_rustls::client::TlsStream<S>);

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> MakeTlsConnect<S> for Connector {
    type Stream = Stream<S>;
    type TlsConnect = Handshake;
    type Error = rustls::pki_types::InvalidDnsNameError;

    fn make_tls_connect(&mut self, host: &str) -> Result<Handshake, Self::Error> {
        Ok(Handshake(self.0.clone(), ServerName::try_from(host)?.to_owned()))
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> TlsConnect<S> for Handshake {
    type Stream = Stream<S>;
    type Error = std::io::Error;
    type Future = Pin<Box<dyn Future<Output = std::io::Result<Stream<S>>> + Send>>;

    fn connect(self, stream: S) -> Self::Future {
        Box::pin(async move { Ok(Stream(tokio_rustls::TlsConnector::from(self.0).connect(self.1, stream).await?)) })
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> tokio_postgres::tls::TlsStream for Stream<S> {
    /// Ties the password exchange to this certificate, so nobody in between can pass it on.
    fn channel_binding(&self) -> ChannelBinding {
        let cert = self.0.get_ref().1.peer_certificates().and_then(|c| c.first());
        cert.and_then(|c| endpoint(c)).map_or_else(ChannelBinding::none, ChannelBinding::tls_server_end_point)
    }
}

/// The hash of a certificate as RFC 5929 defines it: with the hash of its own signature, or
/// SHA-256 where that is MD5 or SHA-1.
fn endpoint(cert: &[u8]) -> Option<Vec<u8>> {
    /// The content of the first DER value, and what follows it.
    fn value(der: &[u8]) -> Option<(&[u8], &[u8])> {
        let first = *der.get(1)? as usize;
        let (size, start) = if first < 0x80 {
            (first, 2)
        } else {
            let n = first & 0x7f;
            if n == 0 || n > 4 {
                return None;
            }
            (der.get(2..2 + n)?.iter().fold(0, |a, b| a << 8 | *b as usize), 2 + n)
        };
        Some((der.get(start..start + size)?, &der[start + size..]))
    }
    // Certificate: the signed part, then the algorithm of the signature.
    let (_, after) = value(value(cert)?.0)?;
    let (algorithm, _) = value(value(after)?.0)?;
    const RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01];
    const ECDSA: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04];
    let bits = match (algorithm.strip_prefix(RSA), algorithm.strip_prefix(ECDSA)) {
        (Some([4 | 5 | 11]), _) | (_, Some([1] | [3, 2])) => 256,
        (Some([12]), _) | (_, Some([3, 3])) => 384,
        (Some([13]), _) | (_, Some([3, 4])) => 512,
        _ => return None,
    };
    Some(match bits {
        256 => sha2::Sha256::digest(cert).to_vec(),
        384 => sha2::Sha384::digest(cert).to_vec(),
        _ => sha2::Sha512::digest(cert).to_vec(),
    })
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for Stream<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Stream<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

/// Accepts every certificate. The server must still own the key that belongs to it.
#[derive(Debug)]
struct Anyone(Arc<CryptoProvider>);

impl ServerCertVerifier for Anyone {
    fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_says_how_to_encrypt_as_libpq_reads_it() {
        let read = |u: &str| from_url(u).unwrap();
        assert_eq!(read("postgres://a@h/d"), ("postgres://a@h/d".into(), None, None));
        assert_eq!(read("postgresql://a@h/d?sslmode=require&channel_binding=require"), ("postgresql://a@h/d?channel_binding=require".into(), Some(Tls::Unverified), None));
        assert_eq!(read("postgres://a@h/d?sslmode=verify-full&sslrootcert=%2Fetc%2Fca.pem"), ("postgres://a@h/d".into(), Some(Tls::Verify), Some("/etc/ca.pem".into())));
        assert_eq!(read("postgres://a@h/d?sslmode=disable").1, Some(Tls::Off));
        assert!(from_url("postgres://a@h/d?sslmode=maybe").is_err());
    }

    #[test]
    fn the_host_name_says_how_far_the_server_is() {
        use Reach::*;
        for (url, r) in
            [("localhost", Here), ("127.0.0.1", Here), ("[::1]", Here), ("localhost.example.com", Far), ("10.0.0.5", Far), ("localhost,db", Nearby), ("db,db.example.com", Far), ("postgres", Nearby)]
        {
            assert_eq!(reach(&format!("postgres://a@{url}/d").parse().unwrap()), r, "{url}");
        }
    }
}
