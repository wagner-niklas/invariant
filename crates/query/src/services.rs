//! `SERVICE <address> { … }` in SPARQL: open data that is asked while a query runs. Only the part
//! between the braces is sent. It is answered on its own and joined here, so no value of yours
//! goes along unless the query names it. A query must not be a way into the network of the server,
//! so only public addresses are asked.

use oxigraph::sparql::results::{QueryResultsFormat, QueryResultsParser, SliceQueryResultsParserOutput};
use oxigraph::sparql::{DefaultServiceHandler, QuerySolutionIter};
use spargebra::{Query, algebra::GraphPattern, term::NamedNode};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;
use tokio::runtime::Handle;

/// A slow service must not hold up a query for ever.
const PATIENCE: Duration = Duration::from_secs(60);
/// An answer is held as a whole.
const MOST_BYTES: usize = 256 << 20;

#[derive(Debug)]
pub struct Unanswered(String);

impl std::fmt::Display for Unanswered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unanswered {}

/// Asks services over HTTP, from a thread that may wait.
pub struct Services {
    runtime: Handle,
    /// Only tests ask this machine.
    local: bool,
}

impl Services {
    pub fn new(runtime: Handle) -> Services {
        Services { runtime, local: false }
    }

    async fn ask(&self, address: &str, query: String) -> Result<Vec<u8>, String> {
        let mut url = reqwest::Url::parse(address).map_err(|e| e.to_string())?;
        let mut get = false;
        // A service that moved is followed to its new address, which is looked at like the first.
        for _ in 0..5 {
            let http = self.client(&url).await?;
            let asked = if get { http.get(url.clone()).query(&[("query", &query)]) } else { http.post(url.clone()).form(&[("query", &query)]) };
            let mut answer = asked.header("accept", "application/sparql-results+json").send().await.map_err(|e| e.without_url().to_string())?;
            let status = answer.status();
            if status.is_redirection() {
                let to = answer.headers().get("location").and_then(|l| l.to_str().ok()).ok_or_else(|| format!("it answered {status}"))?;
                let to = url.join(to).map_err(|e| e.to_string())?;
                if url.scheme() == "https" && to.scheme() != "https" {
                    return Err("it sends on to an address without encryption".into());
                }
                url = to;
                continue;
            }
            // Some take a question only as part of the address.
            if !get && matches!(status.as_u16(), 403 | 405) {
                get = true;
                continue;
            }
            if !status.is_success() {
                return Err(format!("it answered {status}"));
            }
            let mut body = vec![];
            while let Some(part) = answer.chunk().await.map_err(|e| e.without_url().to_string())? {
                if body.len() + part.len() > MOST_BYTES {
                    return Err("its answer is larger than 256 MB; ask for less".into());
                }
                body.extend_from_slice(&part);
            }
            return Ok(body);
        }
        Err("it sends on too many times".into())
    }

    /// A client for one address, if it may be asked.
    async fn client(&self, url: &reqwest::Url) -> Result<reqwest::Client, String> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err("only http and https addresses are asked".into());
        }
        let host = url.host_str().ok_or("the address names no server")?.trim_matches(['[', ']']).to_string();
        let port = url.port_or_known_default().ok_or("the address names no port")?;
        let found: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port)).await.map_err(|e| e.to_string())?.collect();
        if found.is_empty() || !self.local && !found.iter().all(|a| public(a.ip())) {
            return Err("the address is not public".into());
        }
        // The addresses that were looked at are the ones that are asked.
        reqwest::Client::builder()
            .timeout(PATIENCE)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .resolve_to_addrs(&host, &found)
            .user_agent(concat!("Invariant/", env!("CARGO_PKG_VERSION"), " (SPARQL client)"))
            .build()
            .map_err(|e| e.to_string())
    }
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => match ip.to_ipv4() {
            // An IPv4 address written as IPv6, also `::1` and `::`.
            Some(v4) => public_v4(v4),
            None => !ip.is_multicast() && !ip.is_unique_local() && !ip.is_unicast_link_local() && ip.segments()[..2] != [0x64, 0xff9b],
        },
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    // Also what providers share among their customers (100.64.0.0/10).
    !(a == 0 || ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_multicast() || ip.is_broadcast() || a == 100 && (64..128).contains(&b))
}

impl DefaultServiceHandler for Services {
    type Error = Unanswered;

    fn handle(&self, service: &NamedNode, pattern: &GraphPattern, base_iri: Option<&oxiri::Iri<String>>) -> Result<QuerySolutionIter<'static>, Unanswered> {
        let failed = |why: String| Unanswered(format!("SERVICE <{}>: {why}", service.as_str()));
        let query = Query::Select { dataset: None, pattern: pattern.clone(), base_iri: base_iri.cloned() }.to_string();
        let body = self.runtime.block_on(self.ask(service.as_str(), query)).map_err(failed)?;
        let parsed = QueryResultsParser::from_format(QueryResultsFormat::Json).for_slice(&body).map_err(|e| failed(e.to_string()))?;
        let SliceQueryResultsParserOutput::Solutions(rows) = parsed else { return Err(failed("it answered no table".into())) };
        let variables: std::sync::Arc<[_]> = rows.variables().into();
        let rows = rows.collect::<Result<Vec<_>, _>>().map_err(|e| failed(e.to_string()))?;
        Ok(QuerySolutionIter::new(variables, rows.into_iter().map(Ok)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxigraph::sparql::{QueryResults, SparqlEvaluator};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A service on this machine that answers one city, and what it was asked.
    async fn stand_in() -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/sparql", listener.local_addr().unwrap());
        let asked = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut got = vec![0; 8192];
            let n = socket.read(&mut got).await.unwrap();
            let body = r#"{"head":{"vars":["city"]},"results":{"bindings":[{"city":{"type":"literal","value":"Berlin"}}]}}"#;
            let answer = format!("HTTP/1.1 200 OK\r\ncontent-type: application/sparql-results+json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            socket.write_all(answer.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&got[..n]).into_owned()
        });
        (address, asked)
    }

    async fn answer(services: Services, query: String) -> Result<usize, String> {
        tokio::task::spawn_blocking(move || {
            let store = oxigraph::store::Store::new().unwrap();
            let evaluator = SparqlEvaluator::new().with_default_service_handler(services);
            match evaluator.parse_query(&query).unwrap().on_store(&store).execute().map_err(|e| e.to_string())? {
                QueryResults::Solutions(rows) => rows.collect::<Result<Vec<_>, _>>().map(|r| r.len()).map_err(|e| e.to_string()),
                _ => Err("no table".into()),
            }
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_service_is_asked_and_joined_here() {
        let (address, asked) = stand_in().await;
        let services = Services { runtime: Handle::current(), local: true };
        // The value of this side stays here: it is not part of what is sent.
        let query = format!("SELECT ?city WHERE {{ VALUES (?city ?secret) {{ (\"Berlin\" \"kept-here\") }} SERVICE <{address}> {{ ?c <urn:name> ?city }} }}");
        assert_eq!(answer(services, query).await, Ok(1));
        let asked = asked.await.unwrap();
        assert!(asked.contains("query=SELECT") && !asked.contains("kept-here"), "{asked}");
    }

    #[tokio::test]
    async fn the_network_of_the_server_is_not_asked() {
        for address in ["http://127.0.0.1:9/sparql", "http://localhost:9/", "http://[::1]:9/", "http://169.254.169.254/", "http://10.0.0.1/", "file:///etc/passwd"] {
            let said = answer(Services::new(Handle::current()), format!("SELECT * WHERE {{ SERVICE <{address}> {{ ?s ?p ?o }} }}")).await;
            assert!(said.as_ref().is_err_and(|e| e.contains("not public") || e.contains("only http")), "{address}: {said:?}");
        }
    }
}
