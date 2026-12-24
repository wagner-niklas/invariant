//! Who is asking, and what they may do: the one identity check of the web app, the API, MCP and
//! the PostgreSQL protocol.
//!
//! People sign in with a password or an identity provider and then hold a browser session, see
//! [`sessions`]. Programs and assistants hold access tokens, and a small OAuth 2.1 authorization
//! server (authorization code + PKCE S256, dynamic client registration, refresh rotation) lets
//! MCP clients obtain them without anyone copying secrets around.
//!
//! Only SHA-256 hashes of tokens and session ids are stored. A token's secret is shown once.

use anyhow::{Result, anyhow, bail};
use base64::Engine as _;
use parking_lot::{Mutex, RwLock, RwLockReadGuard};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;

mod accounts;
mod directory;
pub mod oidc;
pub mod sessions;
#[cfg(test)]
mod tests;

pub use accounts::{Account, Attempts, Link, SHORTEST_PASSWORD, SIGN_UP, Unusable, acceptable_password, email, is_password, make_password_hash};
use directory::Directory;

/// The origin of what a person holds who signed in with a browser.
pub const SESSION: &str = "session";

#[derive(schemars::JsonSchema, Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Read published knowledge: layers, entities, proposals, revisions, resolve, IRIs.
    Read,
    /// Run SQL and SPARQL (including SQL_TABLE / SPARQL_TABLE) and export.
    Query,
    /// Run discovery, propose and decide on review items.
    Review,
    /// Publish approved changes, roll back, import.
    Publish,
    /// Sources and their credentials, tokens, LLM providers and disclosures.
    Admin,
}

/// Stored rights. A word that is none gives none.
pub(crate) fn known_scopes<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Vec<Scope>, D::Error> {
    Ok(Vec::<String>::deserialize(d)?.iter().filter_map(|s| Scope::parse(s)).collect())
}

impl Scope {
    pub const ALL: [Scope; 5] = [Scope::Read, Scope::Query, Scope::Review, Scope::Publish, Scope::Admin];
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Read => "read",
            Scope::Query => "query",
            Scope::Review => "review",
            Scope::Publish => "publish",
            Scope::Admin => "admin",
        }
    }
    pub fn parse(s: &str) -> Option<Scope> {
        Scope::ALL.into_iter().find(|x| x.as_str() == s)
    }
    pub fn parse_list(s: &str) -> Vec<Scope> {
        let mut v: Vec<Scope> = s.split([' ', ',']).filter_map(Scope::parse).collect();
        v.sort();
        v.dedup();
        v
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TokenKind {
    Access,
    Refresh,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TokenRecord {
    pub id: String,
    pub name: String,
    /// First characters of the secret, enough to recognise it.
    pub prefix: String,
    pub hash: String,
    pub kind: TokenKind,
    #[serde(deserialize_with = "known_scopes")]
    pub scopes: Vec<Scope>,
    pub created_at: String,
    pub created_by: String,
    pub expires_at: Option<String>,
    pub last_used_at: Option<String>,
    pub revoked_at: Option<String>,
    /// `app`, `bootstrap`, `environment`, `session` (a person who signed in) or `oauth:<client_id>`.
    pub origin: String,
    /// For OAuth tokens: the refresh token that belongs to this access token, and vice versa.
    #[serde(default)]
    pub pair: Option<String>,
    /// The account or the token it rests on: when that ends, so does this one.
    #[serde(default)]
    pub granted_by: Option<String>,
    /// The address of the person the token stands for, found when it is shown. Not stored.
    #[serde(skip)]
    pub login: Option<String>,
    /// For a browser session: the state of the account it was made for. Not stored.
    #[serde(skip)]
    pub epoch: u32,
}

impl TokenRecord {
    pub fn active(&self) -> bool {
        self.revoked_at.is_none() && !self.expires_at.as_deref().is_some_and(|e| e < now().as_str())
    }
    pub fn allows(&self, s: Scope) -> bool {
        self.scopes.contains(&Scope::Admin) || self.scopes.contains(&s)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OAuthClient {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
    pub created_at: String,
}

#[derive(Clone, Debug)]
struct AuthCode {
    client_id: String,
    redirect_uri: String,
    challenge: String,
    scopes: Vec<Scope>,
    granted_by: String,
    granter: String,
    expires: std::time::Instant,
    resource: Option<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Persisted {
    /// An administrator has signed in once: the setup link stays closed from then on.
    #[serde(default)]
    pub set_up: bool,
    pub tokens: Vec<TokenRecord>,
    clients: Vec<OAuthClient>,
    #[serde(default)]
    pub accounts: Vec<Account>,
    #[serde(default)]
    pub links: Vec<Link>,
}

impl Persisted {
    /// The token as it counts now, or none if it or what it rests on has ended. Nothing granted
    /// by a person allows more than they may do themselves.
    fn standing(&self, t: &TokenRecord) -> Option<TokenRecord> {
        let mut t = t.active().then(|| t.clone())?;
        let Some(granter) = &t.granted_by else { return Some(t) };
        if let Some(a) = self.accounts.iter().find(|a| a.id == *granter) {
            if !a.scopes.contains(&Scope::Admin) {
                t.scopes.retain(|s| a.scopes.contains(s));
            }
            return (!t.scopes.is_empty()).then_some(t);
        }
        self.tokens.iter().any(|g| g.id == *granter && g.active()).then_some(t)
    }

    /// Ends everything that was granted by this account or token.
    pub fn end_granted(&mut self, granter: &str) {
        for t in self.tokens.iter_mut().filter(|t| t.granted_by.as_deref() == Some(granter)) {
            t.revoked_at.get_or_insert_with(now);
        }
    }
}

/// Who is behind what somebody holds.
#[derive(Clone, Debug, Default)]
pub struct Identity {
    /// None for a token that was made without an account.
    pub email: Option<String>,
    pub admin: bool,
}

pub struct Auth {
    /// What is stored, as it was last read.
    state: RwLock<Persisted>,
    codes: RwLock<BTreeMap<String, AuthCode>>,
    /// Where it is stored; nowhere for a server without a data folder.
    directory: Option<Directory>,
    /// The revision of what was last read or written here. Held while it changes.
    seen: Mutex<String>,
    /// How often somebody tried a password lately.
    pub attempts: Attempts,
    pub(crate) oidc: std::sync::OnceLock<oidc::Oidc>,
    sign_ups_closed: std::sync::atomic::AtomicBool,
    /// Where nothing is stored: sessions and records are kept here.
    pub(crate) memory: Mutex<sessions::Memory>,
}

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Whether a plain HTTP address is on this machine. The whole host counts:
/// localhost.example.com is somewhere else.
pub fn on_this_machine(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| u.scheme() == "http" && matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
}

pub(crate) fn random_secret(prefix: &str) -> String {
    let mut b = [0u8; 32];
    rand::rng().fill_bytes(&mut b);
    format!("{prefix}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b))
}

pub fn hash(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}

#[derive(Serialize)]
pub struct Issued {
    pub token: String,
    pub record: TokenRecord,
}

impl Auth {
    /// Only people who are invited get an account from now on.
    pub fn close_sign_up(&self) {
        self.sign_ups_closed.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn takes_sign_ups(&self) -> bool {
        !self.sign_ups_closed.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The users of a data folder, in `users.db`.
    pub fn open(path: Option<PathBuf>) -> Result<Auth> {
        match path {
            Some(p) => Auth::over(Some(Directory::sqlite(&p)?)),
            None => Auth::over(None),
        }
    }

    /// The users in a PostgreSQL database, for a hosted server.
    pub fn open_postgres(url: &str) -> Result<Auth> {
        Auth::over(Some(Directory::postgres(url)?))
    }

    fn over(directory: Option<Directory>) -> Result<Auth> {
        let mut state = Persisted::default();
        let mut seen = String::new();
        if let Some(d) = &directory {
            seen = d.revision()?;
            state = d.load()?;
        }
        Ok(Auth {
            state: RwLock::new(state),
            codes: RwLock::new(BTreeMap::new()),
            directory,
            seen: seen.into(),
            attempts: Default::default(),
            oidc: Default::default(),
            memory: Default::default(),
            sign_ups_closed: Default::default(),
        })
    }

    /// What is stored, with what another process may have written: `invariant account` and
    /// `invariant token` work while the server runs.
    pub(crate) fn read(&self) -> RwLockReadGuard<'_, Persisted> {
        if let Err(e) = self.reload(&mut self.seen.lock()) {
            tracing::warn!("The stored users could not be read again: {e:#}");
        }
        self.state.read()
    }

    fn reload(&self, seen: &mut String) -> Result<()> {
        let Some(d) = &self.directory else { return Ok(()) };
        let now = d.revision()?;
        if now != *seen {
            *self.state.write() = d.load()?;
            *seen = now;
        }
        Ok(())
    }

    /// Changes what is stored: all of it, or nothing if something fails.
    pub(crate) fn change<R>(&self, f: impl FnOnce(&mut Persisted) -> Result<R>) -> Result<R> {
        let f = |g: &mut Persisted| {
            let out = f(g)?;
            g.set_up |= g.accounts.iter().any(|a| a.is_admin_who_can_sign_in());
            Ok(out)
        };
        let mut seen = self.seen.lock();
        let out = match &self.directory {
            Some(d) => {
                let (out, state, revision) = d.change(f)?;
                *self.state.write() = state;
                *seen = revision;
                out
            }
            None => {
                let mut next = self.state.read().clone();
                let out = f(&mut next)?;
                *self.state.write() = next;
                out
            }
        };
        Ok(out)
    }

    /// Make sure a token with this exact secret exists (for `INVARIANT_ADMIN_TOKEN`).
    pub fn ensure_secret(&self, secret: &str, name: &str, scopes: Vec<Scope>, origin: &str) -> Result<()> {
        if secret.len() < 16 {
            bail!("INVARIANT_ADMIN_TOKEN must be at least 16 characters");
        }
        let h = hash(secret);
        if self.read().tokens.iter().any(|t| t.hash == h && t.revoked_at.is_none()) {
            return Ok(());
        }
        let rec = TokenRecord {
            id: uuid::Uuid::now_v7().to_string(),
            name: name.into(),
            prefix: secret.chars().take(8).collect(),
            hash: h,
            kind: TokenKind::Access,
            scopes,
            created_at: now(),
            created_by: "system".into(),
            expires_at: None,
            last_used_at: None,
            revoked_at: None,
            origin: origin.into(),
            pair: None,
            granted_by: None,
            login: None,
            epoch: 0,
        };
        self.change(|g| {
            g.tokens.push(rec);
            Ok(())
        })
    }

    pub fn issue(&self, name: &str, scopes: Vec<Scope>, created_by: &str, ttl_days: Option<i64>, origin: &str) -> Result<Issued> {
        if scopes.is_empty() {
            bail!("a token needs at least one scope");
        }
        let secret = random_secret("inv_");
        let rec = TokenRecord {
            id: uuid::Uuid::now_v7().to_string(),
            name: name.trim().chars().take(80).collect(),
            prefix: secret.chars().take(10).collect(),
            hash: hash(&secret),
            kind: TokenKind::Access,
            scopes,
            created_at: now(),
            created_by: created_by.into(),
            expires_at: ttl_days.map(|d| (chrono::Utc::now() + chrono::Duration::days(d)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
            last_used_at: None,
            revoked_at: None,
            origin: origin.into(),
            pair: None,
            granted_by: None,
            login: None,
            epoch: 0,
        };
        self.change(|g| {
            g.tokens.push(rec.clone());
            Ok(())
        })?;
        Ok(Issued { token: secret, record: rec })
    }

    /// The tokens of programs and assistants, newest first, and whether each still works.
    pub fn list(&self) -> Vec<(TokenRecord, bool)> {
        let g = self.read();
        g.tokens.iter().rev().filter(|t| t.kind == TokenKind::Access).map(|t| (t.clone(), g.standing(t).is_some())).collect()
    }

    /// Ends a token, the one that belongs to it, and the assistants that were approved with it.
    pub fn revoke(&self, id: &str) -> Result<TokenRecord> {
        self.change(|g| {
            let t = g.tokens.iter_mut().find(|t| t.id == id).ok_or_else(|| anyhow!("no such token"))?;
            t.revoked_at.get_or_insert_with(now);
            let t = t.clone();
            // Before it was recorded what an approval rests on, only the name was.
            let before = |o: &TokenRecord| o.granted_by.is_none() && o.origin.starts_with("oauth:") && !t.origin.starts_with("oauth:") && o.created_by == t.name;
            for o in g.tokens.iter_mut().filter(|o| t.pair.as_ref() == Some(&o.id) || before(o)) {
                o.revoked_at.get_or_insert_with(now);
            }
            g.end_granted(id);
            Ok(t)
        })
    }

    /// Validates a bearer secret. Refresh tokens are never accepted as bearer tokens.
    pub fn check(&self, secret: &str) -> Option<TokenRecord> {
        let h = hash(secret);
        let found = {
            let g = self.read();
            g.tokens.iter().find(|t| t.hash == h && t.kind == TokenKind::Access).and_then(|t| g.standing(t))?
        };
        let found = TokenRecord { login: self.person(&found).email, ..found };
        // Record use at most once a minute to keep writes rare.
        if found.last_used_at.as_deref().is_none_or(|l| l[..16.min(l.len())] != now()[..16]) {
            let _ = self.change(|g| {
                if let Some(t) = g.tokens.iter_mut().find(|t| t.hash == h) {
                    t.last_used_at = Some(now());
                }
                Ok(())
            });
        }
        Some(found)
    }

    /// Whose token this is. One that was made without an account is nobody's.
    pub fn person(&self, t: &TokenRecord) -> Identity {
        let g = self.read();
        let mut from = t.granted_by.clone();
        // A token can rest on another one, and that on an account.
        for _ in 0..8 {
            let Some(id) = from else { break };
            if let Some(a) = g.accounts.iter().find(|a| a.id == id) {
                return Identity { email: Some(a.email.clone()).filter(|e| !e.is_empty()), admin: t.allows(Scope::Admin) };
            }
            from = g.tokens.iter().find(|x| x.id == id).and_then(|x| x.granted_by.clone());
        }
        Identity { email: None, admin: t.allows(Scope::Admin) }
    }

    pub fn register_client(&self, name: &str, redirect_uris: Vec<String>) -> Result<OAuthClient> {
        if redirect_uris.is_empty() {
            bail!("redirect_uris is required");
        }
        for u in &redirect_uris {
            let ok = u.starts_with("https://")
                || on_this_machine(u)
                // Native-app schemes (RFC 8252), e.g. cursor://, vscode://
                || (u.contains("://") && !u.starts_with("http://") && !u.starts_with("javascript:") && !u.starts_with("data:"));
            if !ok {
                bail!("redirect URI {u} must use https or a loopback address");
            }
        }
        let c = OAuthClient {
            client_id: random_secret("client_"),
            client_name: if name.trim().is_empty() { "MCP client".into() } else { name.trim().chars().take(80).collect() },
            redirect_uris,
            created_at: now(),
        };
        self.change(|g| {
            g.clients.push(c.clone());
            Ok(())
        })?;
        Ok(c)
    }

    pub fn client(&self, id: &str) -> Option<OAuthClient> {
        self.read().clients.iter().find(|c| c.client_id == id).cloned()
    }

    /// The consenting person approved: mint a single-use code bound to the PKCE challenge.
    pub fn create_code(&self, client_id: &str, redirect_uri: &str, challenge: &str, scopes: Vec<Scope>, granted_by: &TokenRecord, resource: Option<String>) -> Result<String> {
        let c = self.client(client_id).ok_or_else(|| anyhow!("unknown client"))?;
        if !c.redirect_uris.iter().any(|u| u == redirect_uri) {
            bail!("redirect_uri is not registered for this client");
        }
        if challenge.len() < 43 {
            bail!("a PKCE S256 code_challenge is required");
        }
        // A person can grant no more than they hold.
        let scopes: Vec<Scope> = scopes.into_iter().filter(|s| granted_by.allows(*s)).collect();
        if scopes.is_empty() {
            bail!("none of the requested scopes can be granted by this account");
        }
        let code = random_secret("code_");
        self.codes.write().insert(
            code.clone(),
            AuthCode {
                client_id: client_id.into(),
                redirect_uri: redirect_uri.into(),
                challenge: challenge.into(),
                scopes,
                granted_by: granted_by.name.clone(),
                granter: granted_by.granted_by.clone().unwrap_or_else(|| granted_by.id.clone()),
                expires: std::time::Instant::now() + std::time::Duration::from_secs(300),
                resource,
            },
        );
        Ok(code)
    }

    pub fn exchange_code(&self, code: &str, client_id: &str, redirect_uri: &str, verifier: &str) -> Result<TokenResponse> {
        let c = self.codes.write().remove(code).ok_or_else(|| anyhow!("invalid_grant"))?;
        if c.expires < std::time::Instant::now() || c.client_id != client_id || c.redirect_uri != redirect_uri {
            bail!("invalid_grant");
        }
        let computed = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        if computed != c.challenge {
            bail!("invalid_grant");
        }
        let _ = c.resource;
        self.mint_pair(client_id, c.scopes, &c.granted_by, Some(c.granter))
    }

    pub fn refresh(&self, refresh: &str, client_id: &str) -> Result<TokenResponse> {
        let h = hash(refresh);
        let (old, stands) = {
            let g = self.read();
            let t = g.tokens.iter().find(|t| t.hash == h && t.kind == TokenKind::Refresh).ok_or_else(|| anyhow!("invalid_grant"))?;
            (t.clone(), g.standing(t).is_some())
        };
        if !stands || old.origin != format!("oauth:{client_id}") {
            bail!("invalid_grant");
        }
        // Rotation: the used refresh token and its access token are revoked.
        self.revoke(&old.id)?;
        self.mint_pair(client_id, old.scopes, &old.created_by, old.granted_by)
    }

    fn mint_pair(&self, client_id: &str, scopes: Vec<Scope>, granted_by: &str, granter: Option<String>) -> Result<TokenResponse> {
        let client = self.client(client_id).ok_or_else(|| anyhow!("unknown client"))?;
        let access = random_secret("inv_");
        let refresh = random_secret("invr_");
        let aid = uuid::Uuid::now_v7().to_string();
        let rid = uuid::Uuid::now_v7().to_string();
        let exp = |secs: i64| (chrono::Utc::now() + chrono::Duration::seconds(secs)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let base = |id: &str, secret: &str, kind: TokenKind, ttl: i64, pair: &str| TokenRecord {
            id: id.into(),
            name: client.client_name.clone(),
            prefix: secret.chars().take(10).collect(),
            hash: hash(secret),
            kind,
            scopes: scopes.clone(),
            created_at: now(),
            created_by: granted_by.into(),
            login: None,
            epoch: 0,
            expires_at: Some(exp(ttl)),
            last_used_at: None,
            revoked_at: None,
            origin: format!("oauth:{client_id}"),
            pair: Some(pair.into()),
            granted_by: granter.clone(),
        };
        self.change(|g| {
            let token = base(&aid, &access, TokenKind::Access, 3600, &rid);
            // Who approved it may have lost their access meanwhile.
            if g.standing(&token).is_none() {
                bail!("invalid_grant");
            }
            g.tokens.push(token);
            g.tokens.push(base(&rid, &refresh, TokenKind::Refresh, 30 * 86400, &aid));
            Ok(())
        })?;
        Ok(TokenResponse { access_token: access, token_type: "Bearer".into(), expires_in: 3600, refresh_token: refresh, scope: scopes.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" ") })
    }

    /// RFC 7009: revoke by secret (access or refresh).
    pub fn revoke_secret(&self, secret: &str) {
        let h = hash(secret);
        let id = self.read().tokens.iter().find(|t| t.hash == h).map(|t| t.id.clone());
        if let Some(id) = id {
            let _ = self.revoke(&id);
        }
    }
}

#[derive(Serialize)]
pub struct TokenResponse {
    pub access_token: String,
    pub token_type: String,
    pub expires_in: u64,
    pub refresh_token: String,
    pub scope: String,
}
