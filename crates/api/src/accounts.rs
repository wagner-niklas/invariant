//! Signing up, signing in and managing people over HTTP. What it means is in [`invariant_auth`].
//!
//! Signing in starts a session: a random id in a cookie that page scripts cannot read. Programs
//! do not sign in; they hold access tokens.

use crate::auth::{SESSION, Scope};
use crate::openapi::{get, post, put};
use crate::state::{ApiError, ApiResult, AppState, Caller};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use invariant_auth::sessions::{WHO, Who};
use invariant_auth::{Account, SHORTEST_PASSWORD, Unusable, acceptable_password, is_password, make_password_hash};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use tower_sessions::Session;

pub use invariant_auth::email;

const LONGEST_TYPED: usize = 4000;
const WAITS: &str = "Your account waits for an administrator to let you in.";

/// Hashing takes memory and a processor on purpose, so only a few run at once.
async fn slowly<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    static AT_ONCE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let busy = || ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Too many people are signing in. Try again in a moment.");
    let _permit = tokio::time::timeout(Duration::from_secs(10), AT_ONCE.acquire()).await.map_err(|_| busy())?.map_err(|_| busy())?;
    tokio::task::spawn_blocking(f).await.map_err(|_| busy())
}

fn not_stored(e: tower_sessions::session::Error) -> ApiError {
    tracing::warn!("A session could not be stored: {e:#}");
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Signing in did not work. Try again.")
}

/// Signs this browser in, under a new id: one that somebody planted before is of no use.
pub(crate) async fn start_session(session: &Session, who: Who) -> ApiResult<()> {
    session.flush().await.map_err(not_stored)?;
    session.insert(WHO, who).await.map_err(not_stored)
}

fn refused(e: anyhow::Error) -> ApiError {
    match e.downcast_ref::<Unusable>() {
        Some(Unusable::Link) => ApiError::not_found(e.to_string()),
        Some(Unusable::Password) => ApiError::new(StatusCode::FORBIDDEN, e.to_string()),
        None => e.into(),
    }
}

fn wait(s: &AppState, address: &str) -> ApiResult<()> {
    s.auth.attempts.start(address).map_err(|seconds| ApiError::new(StatusCode::TOO_MANY_REQUESTS, format!("Too many attempts. Try again in {seconds} seconds.")))
}

pub fn routes() -> crate::openapi::Api {
    crate::openapi::Api::new()
        .route("/api/auth", get(ways))
        .route("/api/auth/sign-in", post(sign_in))
        .route("/api/auth/sign-up", post(sign_up))
        .route("/api/auth/oidc", get(crate::oidc::start))
        .route("/api/auth/oidc/callback", get(crate::oidc::callback))
        .route("/api/auth/sign-out", post(sign_out))
        .route("/api/auth/link", post(look_at_link))
        .route("/api/auth/password", post(choose_password))
        .route("/api/auth/change-password", post(change_password))
        .route("/api/auth/events", get(events))
        .route("/api/accounts", get(list).post(invite))
        .route("/api/accounts/{id}", put(set_rights).delete(remove))
        .route("/api/accounts/{id}/link", post(renew_link))
}

/// The secret is behind the `#`: browsers do not send that part, so no log has it.
pub fn link_url(public_url: &str, secret: &str) -> String {
    format!("{public_url}/#link={secret}")
}

/// What the sign-in page has to ask for.
async fn ways(State(s): State<AppState>) -> Json<Value> {
    Json(json!({"accounts": s.auth.has_accounts(), "shared": s.shared, "oidc": s.auth.oidc().map(|o| &o.settings.name),
                "sign_up": s.auth.is_set_up() && s.auth.takes_sign_ups(), "shortest": SHORTEST_PASSWORD}))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct SignIn {
    email: String,
    password: String,
}

async fn sign_in(State(s): State<AppState>, session: Session, Json(b): Json<SignIn>) -> ApiResult<Json<Value>> {
    let wrong = || ApiError::new(StatusCode::FORBIDDEN, Unusable::Password.to_string());
    let address = b.email.trim().to_lowercase();
    wait(&s, &address)?;
    if b.password.len() > LONGEST_TYPED {
        return Err(wrong());
    }
    let account = s.auth.accounts().into_iter().find(|a| a.email == address && a.password.is_some());
    let stored = account.as_ref().and_then(|a| a.password.clone());
    let password = b.password;
    let (stored, right) = slowly(move || {
        let right = is_password(stored.as_deref(), &password);
        (stored, right)
    })
    .await?;
    let (Some(a), Some(stored), true) = (account, stored, right) else {
        // What was typed is not repeated: it may be a password in the wrong field.
        s.auth.record("failed", "A sign-in failed: wrong email address or password");
        return Err(wrong());
    };
    let who = s.auth.signed_in(&a.id, &stored).map_err(|_| wrong())?;
    s.auth.attempts.succeeded(&address);
    let Some(who) = who else { return Err(ApiError::new(StatusCode::FORBIDDEN, WAITS)) };
    start_session(&session, who).await?;
    s.auth.record("signed_in", format!("human:{} signed in", a.name));
    Ok(Json(json!({"signed_in": true})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct SignUp {
    email: String,
    name: String,
    password: String,
}

/// Answers the same whether or not the address has an account.
async fn sign_up(State(s): State<AppState>, Json(b): Json<SignUp>) -> ApiResult<Json<Value>> {
    if !s.auth.takes_sign_ups() {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Signing up is switched off here. Ask an administrator for an invitation."));
    }
    let address = email(&b.email)?;
    acceptable_password(&b.password)?;
    wait(&s, &address)?;
    let password = b.password;
    let password = slowly(move || make_password_hash(&password)).await??;
    if s.auth.sign_up(&address, &b.name, password)? {
        s.auth.record("signed_up", format!("{address} signed up and waits to be let in"));
    }
    Ok(Json(json!({"waiting": true})))
}

async fn sign_out(State(s): State<AppState>, session: Session, c: Caller) -> ApiResult<StatusCode> {
    // The token of a program stays: others may use it.
    if c.0.origin == SESSION {
        session.flush().await.map_err(not_stored)?;
        s.auth.record("signed_out", format!("{} signed out", c.who()));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(schemars::JsonSchema, Deserialize)]
struct UseLink {
    link: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    password: String,
}

async fn look_at_link(State(s): State<AppState>, Json(b): Json<UseLink>) -> ApiResult<Json<Value>> {
    let a = s.auth.link(&b.link).ok_or_else(|| ApiError::not_found(Unusable::Link.to_string()))?;
    Ok(Json(json!({"email": a.email, "name": a.name, "shortest": SHORTEST_PASSWORD})))
}

async fn choose_password(State(s): State<AppState>, session: Session, Json(b): Json<UseLink>) -> ApiResult<Json<Value>> {
    // Checked first: hashing is work that only somebody with a link may cause.
    s.auth.link(&b.link).ok_or_else(|| ApiError::not_found(Unusable::Link.to_string()))?;
    acceptable_password(&b.password)?;
    let password = b.password;
    let password = slowly(move || make_password_hash(&password)).await??;
    let who = s.auth.use_link(&b.link, b.email.as_deref(), &b.name, password).map_err(refused)?;
    s.auth.record("password", format!("human:{} chose a password with a link", b.name.trim()));
    start_session(&session, who).await?;
    Ok(Json(json!({"signed_in": true})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct ChangePassword {
    current: String,
    password: String,
}

async fn change_password(State(s): State<AppState>, session: Session, c: Caller, Json(b): Json<ChangePassword>) -> ApiResult<Json<Value>> {
    let account = c.0.granted_by.clone().filter(|_| c.0.origin == SESSION);
    let account = account.and_then(|id| s.auth.accounts().into_iter().find(|a| a.id == id));
    let Some(a) = account else { return Err(ApiError::new(StatusCode::FORBIDDEN, "Sign in with your account to change its password.")) };
    let Some(stored) = a.password.clone() else { return Err(ApiError::bad("This account signs in without a password.")) };
    acceptable_password(&b.password)?;
    wait(&s, &a.email)?;
    let (current, password) = (b.current, b.password);
    let (stored, hashed) = slowly(move || {
        let hashed = (current.len() <= LONGEST_TYPED && is_password(Some(&stored), &current)).then(|| make_password_hash(&password));
        (stored, hashed)
    })
    .await?;
    let Some(hashed) = hashed else {
        s.auth.record("failed", format!("{} gave a wrong password while changing it", c.who()));
        return Err(ApiError::new(StatusCode::FORBIDDEN, "The current password is wrong."));
    };
    let who = s.auth.change_password(&a.id, &stored, hashed?).map_err(refused)?;
    s.auth.attempts.succeeded(&a.email);
    start_session(&session, who).await?;
    s.auth.record("password", format!("{} changed their password", c.who()));
    Ok(Json(json!({"changed": true})))
}

async fn events(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    Ok(Json(json!({"events": s.auth.events(500)?})))
}

async fn list(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    let accounts: Vec<Value> = s.auth.accounts().iter().map(|a| shown(a, &c)).collect();
    let locked: Vec<&str> =
        [(s.app.secret_file().locked(), "credentials of the sources"), (s.llm.key_file().locked(), "API keys of the models")].into_iter().filter(|(l, _)| *l).map(|(_, what)| what).collect();
    Ok(Json(json!({"accounts": accounts, "storage": {"encrypted": s.app.secret_file().encrypted(), "shared": s.shared, "locked": locked}})))
}

/// Never with the hash of the password.
fn shown(a: &Account, c: &Caller) -> Value {
    json!({"id": a.id, "email": a.email, "name": a.name, "scopes": a.scopes, "created_at": a.created_at, "created_by": a.created_by,
           "signed_in_at": a.signed_in_at, "waiting": !a.waits() && a.password.is_none() && a.identity.is_none(), "asks": a.waits(),
           "you": c.0.granted_by.as_ref() == Some(&a.id)})
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Invite {
    email: String,
    scopes: Vec<Scope>,
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Rights {
    scopes: Vec<Scope>,
}

async fn invite(State(s): State<AppState>, c: Caller, Json(b): Json<Invite>) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    let (a, link) = s.auth.invite(&b.email, b.scopes, &c.who())?;
    s.auth.record("invited", format!("{} invited {}", c.who(), a.email));
    Ok(Json(json!({"link": link_url(&s.public_url, &link), "account": shown(&a, &c)})))
}

async fn renew_link(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    let (a, link) = s.auth.renew_link(&id)?;
    s.auth.record("password", format!("{} made a new link for {}", c.who(), a.email));
    // A password is reset within a day, an invitation may take a week.
    let days = if a.password.is_some() { 1 } else { 7 };
    Ok(Json(json!({"link": link_url(&s.public_url, &link), "account": shown(&a, &c), "days": days})))
}

/// An administrator cannot lock themselves out, so there is always one left.
fn not_yourself(c: &Caller, id: &str) -> ApiResult<()> {
    if c.0.granted_by.as_deref() == Some(id) {
        return Err(ApiError::bad("Another administrator has to do this with your own account."));
    }
    Ok(())
}

async fn set_rights(State(s): State<AppState>, c: Caller, Path(id): Path<String>, Json(b): Json<Rights>) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    not_yourself(&c, &id)?;
    let a = s.auth.set_rights(&id, b.scopes)?;
    s.auth.record("rights", format!("{} changed the rights of {} to {}", c.who(), a.email, a.scopes.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
    Ok(Json(shown(&a, &c)))
}

async fn remove(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    not_yourself(&c, &id)?;
    let a = s.auth.remove_account(&id)?;
    s.auth.record("removed", format!("{} removed the account of {}", c.who(), a.email));
    Ok(Json(json!({"removed": a.id})))
}

#[cfg(test)]
mod tests;
