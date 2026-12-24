//! The two requests of a sign-in through an identity provider. The protocol is in
//! [`invariant_auth::oidc`].

use crate::state::AppState;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use invariant_auth::oidc::PATIENCE;
use serde::Deserialize;
use tower_sessions::Session;

pub use invariant_auth::oidc::{Refused, Settings};

/// The browser that started a sign-in is the only one that can end it.
const STARTED: &str = "invariant_oidc";

fn redirect_uri(s: &AppState) -> String {
    format!("{}/api/auth/oidc/callback", s.public_url)
}

fn cookie(s: &AppState, name: &str, value: &str, path: &str, seconds: u64, only_http: bool) -> String {
    let secure = if s.public_url.starts_with("https://") { "; Secure" } else { "" };
    let http = if only_http { "; HttpOnly" } else { "" };
    format!("{name}={value}; Path={path}; Max-Age={seconds}; SameSite=Lax{secure}{http}")
}

fn go(to: String, cookies: &[String]) -> Response {
    let mut response = (StatusCode::SEE_OTHER, [(header::LOCATION, to), (header::CACHE_CONTROL, "no-store".into())]).into_response();
    for c in cookies {
        if let Ok(c) = c.parse() {
            response.headers_mut().append(header::SET_COOKIE, c);
        }
    }
    response
}

fn back(s: &AppState, why: Refused) -> Response {
    let code = match why {
        Refused::Unknown => "unknown",
        Refused::Waiting => "waiting",
        Refused::Unchecked => "unchecked",
        Refused::Failed => "failed",
    };
    go(format!("{}/#signin={code}", s.public_url), &[])
}

pub async fn start(State(s): State<AppState>) -> Response {
    let Some(oidc) = s.auth.oidc() else { return StatusCode::NOT_FOUND.into_response() };
    match oidc.start(&redirect_uri(&s)).await {
        Ok((url, state)) => go(url, &[cookie(&s, STARTED, &state, "/api/auth/oidc", PATIENCE.as_secs(), true)]),
        Err(e) => {
            tracing::warn!("A sign-in through the identity provider could not start: {e:#}");
            back(&s, Refused::Failed)
        }
    }
}

#[derive(schemars::JsonSchema, Deserialize)]
pub struct Answered {
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub state: String,
}

pub async fn callback(State(s): State<AppState>, session: Session, headers: HeaderMap, Query(q): Query<Answered>) -> Response {
    let Some(oidc) = s.auth.oidc() else { return StatusCode::NOT_FOUND.into_response() };
    let started = headers.get_all(header::COOKIE).iter().filter_map(|c| c.to_str().ok()).flat_map(|c| c.split(';')).any(|c| c.trim().split_once('=') == Some((STARTED, q.state.as_str())));
    if !started || q.code.is_empty() {
        return back(&s, Refused::Failed);
    }
    let found = match oidc.finish(&redirect_uri(&s), &q.state, &q.code).await {
        Ok(person) => s.auth.sign_in_as(&person),
        Err(why) => Err(why),
    };
    match found {
        Ok(who) => {
            let name = s.auth.session(&who).map(|t| t.name).unwrap_or_default();
            if crate::accounts::start_session(&session, who).await.is_err() {
                return back(&s, Refused::Failed);
            }
            s.auth.record("signed_in", format!("human:{name} signed in through {}", oidc.settings.name));
            go(format!("{}/", s.public_url), &[cookie(&s, STARTED, "", "/api/auth/oidc", 0, true)])
        }
        Err(why) => {
            s.auth.record("failed", "A sign-in through the identity provider was refused");
            back(&s, why)
        }
    }
}

#[cfg(test)]
mod tests;
