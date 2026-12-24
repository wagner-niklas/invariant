//! OAuth 2.1 endpoints for MCP clients:
//! RFC 8414 authorization-server metadata, RFC 9728 protected-resource metadata,
//! RFC 7591 dynamic client registration, authorization code + PKCE (S256 only),
//! refresh-token rotation, RFC 7009 revocation and RFC 9207 issuer identification. Consent is given in the Invariant app by
//! a signed-in person, who can grant no more than their own token holds.

use crate::auth::Scope;
use crate::state::{ApiError, ApiResult, AppState, Caller};
use axum::Json;
use axum::extract::{Form, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/.well-known/oauth-authorization-server", get(as_metadata))
        .route("/.well-known/openid-configuration", get(as_metadata))
        .route("/.well-known/oauth-protected-resource", get(pr_metadata))
        .route("/.well-known/oauth-protected-resource/mcp", get(pr_metadata))
        .route("/oauth/register", post(register))
        .route("/oauth/authorize", get(authorize))
        .route("/oauth/token", post(token))
        .route("/oauth/revoke", post(revoke))
        .route("/api/oauth/request", get(describe_request))
        .route("/api/oauth/consent", post(consent))
}

fn scopes_supported() -> Vec<&'static str> {
    Scope::ALL.iter().map(|s| s.as_str()).collect()
}

async fn as_metadata(State(s): State<AppState>) -> Json<Value> {
    let u = &s.public_url;
    Json(json!({
        "issuer": u,
        "authorization_endpoint": format!("{u}/oauth/authorize"),
        "token_endpoint": format!("{u}/oauth/token"),
        "registration_endpoint": format!("{u}/oauth/register"),
        "revocation_endpoint": format!("{u}/oauth/revoke"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": scopes_supported(),
        "authorization_response_iss_parameter_supported": true,
        "service_documentation": format!("{u}/docs/mcp"),
    }))
}

async fn pr_metadata(State(s): State<AppState>) -> Json<Value> {
    Json(json!({
        "resource": format!("{}/mcp", s.public_url),
        "authorization_servers": [s.public_url],
        "scopes_supported": ["read", "query"],
        "bearer_methods_supported": ["header"],
        "resource_name": "Invariant",
    }))
}

fn oauth_error(status: StatusCode, code: &str, desc: &str) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(json!({"error": code, "error_description": desc}))).into_response()
}

#[derive(schemars::JsonSchema, Deserialize)]
struct RegisterReq {
    #[serde(default)]
    client_name: String,
    #[serde(default)]
    redirect_uris: Vec<String>,
}

async fn register(State(s): State<AppState>, Json(b): Json<RegisterReq>) -> Response {
    match s.auth.register_client(&b.client_name, b.redirect_uris) {
        Ok(c) => {
            s.app.log("oauth", format!("Client \"{}\" registered", c.client_name));
            (
                StatusCode::CREATED,
                Json(json!({
                    "client_id": c.client_id, "client_name": c.client_name, "redirect_uris": c.redirect_uris,
                    "token_endpoint_auth_method": "none", "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"],
                })),
            )
                .into_response()
        }
        Err(e) => oauth_error(StatusCode::BAD_REQUEST, "invalid_client_metadata", &format!("{e:#}")),
    }
}

#[derive(schemars::JsonSchema, Deserialize, Clone)]
struct AuthorizeQ {
    response_type: Option<String>,
    client_id: Option<String>,
    redirect_uri: Option<String>,
    scope: Option<String>,
    state: Option<String>,
    code_challenge: Option<String>,
    code_challenge_method: Option<String>,
    resource: Option<String>,
}

fn check_request(s: &AppState, q: &AuthorizeQ) -> Result<crate::auth::OAuthClient, String> {
    let client = q.client_id.as_deref().and_then(|c| s.auth.client(c)).ok_or("unknown client_id")?;
    let ru = q.redirect_uri.as_deref().ok_or("redirect_uri is required")?;
    if !client.redirect_uris.iter().any(|u| u == ru) {
        return Err("redirect_uri is not registered for this client".into());
    }
    Ok(client)
}

/// Validates the request, then hands the person to the consent screen in the app.
async fn authorize(State(s): State<AppState>, Query(q): Query<AuthorizeQ>, uri: axum::http::Uri) -> Response {
    let client = match check_request(&s, &q) {
        Ok(c) => c,
        // Never redirect to an unverified URI.
        Err(e) => return (StatusCode::BAD_REQUEST, format!("Invalid authorization request: {e}")).into_response(),
    };
    let redirect = q.redirect_uri.clone().unwrap();
    let fail = |code: &str, desc: &str| {
        let mut u = format!(
            "{redirect}{}error={code}&error_description={}&iss={}",
            if redirect.contains('?') { '&' } else { '?' },
            invariant_core::vocab::enc(desc),
            invariant_core::vocab::enc(&s.public_url)
        );
        if let Some(st) = &q.state {
            u.push_str(&format!("&state={}", invariant_core::vocab::enc(st)));
        }
        Redirect::to(&u).into_response()
    };
    if q.response_type.as_deref() != Some("code") {
        return fail("unsupported_response_type", "only response_type=code is supported");
    }
    if q.code_challenge_method.as_deref() != Some("S256") || q.code_challenge.as_deref().map(|c| c.len() < 43).unwrap_or(true) {
        return fail("invalid_request", "PKCE with code_challenge_method=S256 is required");
    }
    let _ = client;
    Redirect::to(&format!("/authorize?{}", uri.query().unwrap_or(""))).into_response()
}

async fn describe_request(State(s): State<AppState>, c: Caller, Query(q): Query<AuthorizeQ>) -> ApiResult<Json<Value>> {
    let client = check_request(&s, &q).map_err(ApiError::bad)?;
    let requested = match q.scope.as_deref() {
        Some(sc) if !sc.trim().is_empty() => Scope::parse_list(sc),
        _ => vec![Scope::Read, Scope::Query],
    };
    let grantable: Vec<Scope> = requested.iter().copied().filter(|s| c.0.allows(*s)).collect();
    Ok(Json(json!({"client": {"name": client.client_name, "redirect_uri": q.redirect_uri, "registered": client.created_at},
                   "requested": requested, "grantable": grantable, "you": c.0.name, "resource": q.resource})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct ConsentReq {
    approve: bool,
    #[serde(flatten)]
    request: ConsentParams,
    scopes: Option<Vec<Scope>>,
}

#[derive(schemars::JsonSchema, Deserialize)]
struct ConsentParams {
    client_id: String,
    redirect_uri: String,
    state: Option<String>,
    code_challenge: String,
    resource: Option<String>,
}

async fn consent(State(s): State<AppState>, c: Caller, Json(b): Json<ConsentReq>) -> ApiResult<Json<Value>> {
    let p = &b.request;
    let q = AuthorizeQ {
        response_type: Some("code".into()),
        client_id: Some(p.client_id.clone()),
        redirect_uri: Some(p.redirect_uri.clone()),
        scope: None,
        state: p.state.clone(),
        code_challenge: Some(p.code_challenge.clone()),
        code_challenge_method: Some("S256".into()),
        resource: p.resource.clone(),
    };
    let client = check_request(&s, &q).map_err(ApiError::bad)?;
    let sep = if p.redirect_uri.contains('?') { '&' } else { '?' };
    // `iss` says which server answers, so that a client with several cannot be misled (RFC 9207).
    let state = format!("{}&iss={}", p.state.as_ref().map(|st| format!("&state={}", invariant_core::vocab::enc(st))).unwrap_or_default(), invariant_core::vocab::enc(&s.public_url));
    if !b.approve {
        s.app.log("oauth", format!("{} denied access to \"{}\"", c.who(), client.client_name));
        return Ok(Json(json!({"redirect": format!("{}{sep}error=access_denied{state}", p.redirect_uri)})));
    }
    let scopes = b.scopes.unwrap_or_else(|| vec![Scope::Read, Scope::Query]);
    let code = s.auth.create_code(&p.client_id, &p.redirect_uri, &p.code_challenge, scopes, &c.0, p.resource.clone())?;
    s.app.log("oauth", format!("{} granted \"{}\" access", c.who(), client.client_name));
    Ok(Json(json!({"redirect": format!("{}{sep}code={}{state}", p.redirect_uri, invariant_core::vocab::enc(&code))})))
}

#[derive(Deserialize)]
struct TokenReq {
    grant_type: String,
    code: Option<String>,
    redirect_uri: Option<String>,
    client_id: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
}

async fn token(State(s): State<AppState>, Form(f): Form<TokenReq>) -> Response {
    let client_id = f.client_id.clone().unwrap_or_default();
    let res = match f.grant_type.as_str() {
        "authorization_code" => match (&f.code, &f.redirect_uri, &f.code_verifier) {
            (Some(code), Some(ru), Some(v)) => s.auth.exchange_code(code, &client_id, ru, v),
            _ => return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "code, redirect_uri, client_id and code_verifier are required"),
        },
        "refresh_token" => match &f.refresh_token {
            Some(r) => s.auth.refresh(r, &client_id),
            None => return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "refresh_token is required"),
        },
        _ => return oauth_error(StatusCode::BAD_REQUEST, "unsupported_grant_type", "use authorization_code or refresh_token"),
    };
    match res {
        Ok(t) => (StatusCode::OK, [(header::CACHE_CONTROL, "no-store"), (header::PRAGMA, "no-cache")], Json(json!(t))).into_response(),
        Err(_) => oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "the grant is invalid, expired, already used or was issued to another client"),
    }
}

#[derive(Deserialize)]
struct RevokeReq {
    token: String,
}

async fn revoke(State(s): State<AppState>, Form(f): Form<RevokeReq>) -> StatusCode {
    s.auth.revoke_secret(&f.token);
    StatusCode::OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{caller, state};

    /// RFC 9207: a client that talks to several servers can tell which one answered.
    #[tokio::test]
    async fn every_answer_names_the_issuer() {
        let s = state();
        assert_eq!(as_metadata(State(s.clone())).await.0["authorization_response_iss_parameter_supported"], true);
        let client = s.auth.register_client("test", vec!["https://client.test/back".into()]).unwrap().client_id;
        let iss = format!("iss={}", invariant_core::vocab::enc(&s.public_url));
        let q: AuthorizeQ = serde_json::from_value(json!({"response_type": "token", "client_id": client, "redirect_uri": "https://client.test/back"})).unwrap();
        let refused = authorize(State(s.clone()), Query(q), "/oauth/authorize".parse().unwrap()).await;
        let to = refused.headers()[header::LOCATION].to_str().unwrap().to_string();
        assert!(to.starts_with("https://client.test/back?error=unsupported_response_type") && to.contains(&iss), "{to}");
        for approve in [true, false] {
            let req: ConsentReq =
                serde_json::from_value(json!({"approve": approve, "client_id": client, "redirect_uri": "https://client.test/back", "state": "x", "code_challenge": "c".repeat(43)})).unwrap();
            let Ok(answer) = consent(State(s.clone()), caller(&s, vec![Scope::Read]), Json(req)).await else { panic!("refused") };
            let to = answer.0["redirect"].as_str().unwrap().to_string();
            assert!(to.contains(if approve { "?code=" } else { "?error=access_denied" }) && to.contains(&iss), "{to}");
        }
    }

    #[test]
    fn plain_http_is_for_this_machine_only() {
        let s = state();
        for (uri, ok) in
            [("http://localhost:3000/cb", true), ("http://127.0.0.1/cb", true), ("https://client.test/cb", true), ("http://localhost.example.com/cb", false), ("http://client.test/cb", false)]
        {
            assert_eq!(s.auth.register_client("test", vec![uri.into()]).is_ok(), ok, "{uri}");
        }
    }
}
