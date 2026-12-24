//! The callback, against a provider that only says where it is.

use super::*;
use axum::Json;
use axum::routing::get;
use invariant_auth::sessions::Store;
use serde_json::json;
use std::sync::Arc;
use tower_sessions::Session;

async fn provider() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let about = json!({"issuer": issuer, "authorization_endpoint": format!("{issuer}/authorize"), "token_endpoint": format!("{issuer}/token"), "jwks_uri": format!("{issuer}/keys"),
        "response_types_supported": ["code"], "subject_types_supported": ["public"], "id_token_signing_alg_values_supported": ["RS256"]});
    let router = axum::Router::new().route("/.well-known/openid-configuration", get(move || async move { Json(about) })).route("/keys", get(|| async { Json(json!({"keys": []})) }));
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    issuer
}

/// An answer that reaches another browser than the one that asked signs nobody in.
#[tokio::test(flavor = "multi_thread")]
async fn the_answer_counts_only_in_the_browser_that_asked() {
    let issuer = provider().await;
    let auth = Arc::new(crate::auth::Auth::open(None).unwrap());
    auth.use_oidc(Settings { issuer, client_id: "invariant".into(), client_secret: None, name: "Test".into(), trust_email: false });
    let s = AppState { auth, ..crate::testing::state() };
    let started = start(State(s.clone())).await;
    assert_eq!(started.status(), StatusCode::SEE_OTHER);
    let to = started.headers()[header::LOCATION].to_str().unwrap().to_string();
    let state = reqwest::Url::parse(&to).unwrap().query_pairs().find(|p| p.0 == "state").unwrap().1.into_owned();
    let session = Session::new(None, Arc::new(Store(s.auth.clone())), None);
    let answer = callback(State(s.clone()), session, HeaderMap::new(), Query(Answered { code: "code".into(), state })).await;
    assert!(answer.headers()[header::LOCATION].to_str().unwrap().ends_with("#signin=failed"));
    assert!(answer.headers().get(header::SET_COOKIE).is_none());
}
