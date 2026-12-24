//! Signing in through an organisation's identity provider (OpenID Connect, authorization code with
//! PKCE). Who may sign in is still decided here: an administrator invites an email address, and
//! the provider says who holds it. Email and password keep working beside it.

use crate::{Auth, on_this_machine};
use anyhow::{Context, Result, anyhow, bail};
use openidconnect::core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata};
use openidconnect::{AuthorizationCode, ClientId, ClientSecret, CsrfToken, IssuerUrl, Nonce, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope, TokenResponse};
use parking_lot::Mutex;
use std::time::{Duration, Instant};

/// How long somebody may take at the provider.
pub const PATIENCE: Duration = Duration::from_secs(600);
/// The most sign-ins under way at once. The oldest gives way.
const WAITING: usize = 1000;

#[derive(Clone)]
pub struct Settings {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    /// What the button says: "Sign in with …".
    pub name: String,
    /// Take the address the provider gives although it does not say that it checked it. Only for
    /// a provider of one's own organisation, where nobody else decides what an address is.
    pub trust_email: bool,
}

impl Settings {
    /// From `INVARIANT_OIDC_ISSUER`, `…_CLIENT_ID`, `…_CLIENT_SECRET`, `…_NAME` and `…_TRUST_EMAIL`.
    pub fn from_environment() -> Result<Option<Settings>> {
        let get = |name: &str| std::env::var(format!("INVARIANT_OIDC_{name}")).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let Some(issuer) = get("ISSUER") else { return Ok(None) };
        if !issuer.starts_with("https://") && !on_this_machine(&issuer) {
            bail!("INVARIANT_OIDC_ISSUER must start with https://");
        }
        let client_id = get("CLIENT_ID").context("INVARIANT_OIDC_ISSUER is set, so INVARIANT_OIDC_CLIENT_ID has to be")?;
        let trust_email = matches!(get("TRUST_EMAIL").as_deref(), Some("1" | "true"));
        Ok(Some(Settings { issuer, client_id, client_secret: get("CLIENT_SECRET"), name: get("NAME").unwrap_or_else(|| "single sign-on".into()), trust_email }))
    }
}

struct Waiting {
    state: String,
    verifier: String,
    nonce: String,
    since: Instant,
}

pub struct Oidc {
    pub settings: Settings,
    waiting: Mutex<Vec<Waiting>>,
}

/// Why somebody is not signed in, as the page is told.
#[derive(Debug, PartialEq)]
pub enum Refused {
    /// Nobody invited this address.
    Unknown,
    /// They signed up, and nobody let them in yet.
    Waiting,
    /// The provider does not say that the address is theirs.
    Unchecked,
    Failed,
}

/// What the provider says about whoever signed in.
pub struct Person {
    /// The provider and its name for them, which stays when their address changes.
    pub identity: String,
    pub email: String,
    pub name: Option<String>,
}

async fn send(http: reqwest::Client, request: openidconnect::HttpRequest) -> Result<openidconnect::HttpResponse, std::io::Error> {
    let other = |e: &dyn std::fmt::Display| std::io::Error::other(e.to_string());
    let request = reqwest::Request::try_from(request).map_err(|e| other(&e))?;
    let answer = http.execute(request).await.map_err(|e| other(&e))?;
    let mut back = openidconnect::http::Response::builder().status(answer.status());
    for (name, value) in answer.headers() {
        back = back.header(name, value);
    }
    let body = answer.bytes().await.map_err(|e| other(&e))?;
    back.body(body.to_vec()).map_err(|e| other(&e))
}

fn http() -> Result<reqwest::Client> {
    // A redirect could lead anywhere on the server's own network.
    Ok(reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(15)).build()?)
}

impl Oidc {
    pub fn new(settings: Settings) -> Oidc {
        Oidc { settings, waiting: Mutex::default() }
    }

    async fn metadata(&self, http: &reqwest::Client) -> Result<CoreProviderMetadata> {
        // Read each time: sign-ins are rare, and keys of providers change.
        let ask = |r| send(http.clone(), r);
        CoreProviderMetadata::discover_async(IssuerUrl::new(self.settings.issuer.clone())?, &ask).await.map_err(|e| anyhow!("the identity provider cannot be reached: {e}"))
    }

    /// Where to send the browser, and the secret that binds the answer to it.
    pub async fn start(&self, redirect: &str) -> Result<(String, String)> {
        let http = http()?;
        let client = CoreClient::from_provider_metadata(self.metadata(&http).await?, ClientId::new(self.settings.client_id.clone()), self.settings.client_secret.clone().map(ClientSecret::new))
            .set_redirect_uri(RedirectUrl::new(redirect.into())?);
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, state, nonce) = client
            .authorize_url(CoreAuthenticationFlow::AuthorizationCode, CsrfToken::new_random, Nonce::new_random)
            .add_scope(Scope::new("email".into()))
            .add_scope(Scope::new("profile".into()))
            .set_pkce_challenge(challenge)
            .url();
        let state = state.secret().clone();
        let mut waiting = self.waiting.lock();
        waiting.retain(|w| w.since.elapsed() < PATIENCE);
        if waiting.len() >= WAITING {
            waiting.remove(0);
        }
        waiting.push(Waiting { state: state.clone(), verifier: verifier.secret().clone(), nonce: nonce.secret().clone(), since: Instant::now() });
        Ok((url.to_string(), state))
    }

    /// Exchanges the code for who signed in. Each state works once.
    pub async fn finish(&self, redirect: &str, state: &str, code: &str) -> Result<Person, Refused> {
        let waiting = {
            let mut all = self.waiting.lock();
            let at = all.iter().position(|w| w.state == state && w.since.elapsed() < PATIENCE).ok_or(Refused::Failed)?;
            all.remove(at)
        };
        let person = async {
            let http = http()?;
            let client = CoreClient::from_provider_metadata(self.metadata(&http).await?, ClientId::new(self.settings.client_id.clone()), self.settings.client_secret.clone().map(ClientSecret::new))
                .set_redirect_uri(RedirectUrl::new(redirect.into())?);
            let ask = |r| send(http.clone(), r);
            let answer = client
                .exchange_code(AuthorizationCode::new(code.into()))?
                .set_pkce_verifier(PkceCodeVerifier::new(waiting.verifier))
                .request_async(&ask)
                .await
                .map_err(|e| anyhow!("the identity provider refused the code: {e}"))?;
            let token = answer.id_token().context("the identity provider sent no ID token")?;
            // Signature, issuer, audience, time and nonce.
            let claims = token.claims(&client.id_token_verifier(), &Nonce::new(waiting.nonce))?;
            let email = claims.email().map(|e| e.as_str().to_string());
            let name = claims.name().and_then(|n| n.get(None)).map(|n| n.as_str().to_string());
            anyhow::Ok((format!("{} {}", claims.issuer().as_str(), claims.subject().as_str()), email, claims.email_verified(), name))
        };
        let (identity, email, verified, name) = person.await.map_err(|e| {
            tracing::warn!("A sign-in through the identity provider failed: {e:#}");
            Refused::Failed
        })?;
        match email {
            Some(email) if verified == Some(true) || self.settings.trust_email => Ok(Person { identity, email, name }),
            _ => Err(Refused::Unchecked),
        }
    }
}

impl Auth {
    pub fn use_oidc(&self, settings: Settings) {
        let _ = self.oidc.set(Oidc::new(settings));
    }

    pub fn oidc(&self) -> Option<&Oidc> {
        self.oidc.get()
    }
}

#[cfg(test)]
mod tests;
