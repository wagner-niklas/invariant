//! Against an identity provider of its own, which signs real ID tokens.

use super::*;
use crate::sessions::Who;
use crate::{Auth, Scope as Right};
use axum::Json;
use axum::http::StatusCode;
use axum::routing::{get, post};
use base64::Engine as _;
use openidconnect::core::{CoreIdToken, CoreIdTokenClaims, CoreJsonWebKeySet, CoreJwsSigningAlgorithm, CoreRsaPrivateSigningKey};
use openidconnect::{Audience, EmptyAdditionalClaims, EndUserEmail, PrivateSigningKey, StandardClaims, SubjectIdentifier};
use rsa::pkcs1::EncodeRsaPrivateKey;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;

const REDIRECT: &str = "http://localhost:8080/api/auth/oidc/callback";

/// What the provider answers with next.
#[derive(Clone, Default)]
struct Says {
    subject: String,
    email: String,
    checked: bool,
    nonce: String,
    challenge: String,
}

async fn provider() -> (String, Arc<Mutex<Says>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let key = rsa::RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap().to_pkcs1_pem(Default::default()).unwrap();
    let key = Arc::new(CoreRsaPrivateSigningKey::from_pem(&key, None).unwrap());
    let says: Arc<Mutex<Says>> = Default::default();
    let keys = serde_json::to_value(CoreJsonWebKeySet::new(vec![key.as_verification_key()])).unwrap();
    let about = json!({"issuer": issuer, "authorization_endpoint": format!("{issuer}/authorize"), "token_endpoint": format!("{issuer}/token"), "jwks_uri": format!("{issuer}/keys"),
        "response_types_supported": ["code"], "subject_types_supported": ["public"], "id_token_signing_alg_values_supported": ["RS256"]});
    let (at, answers) = (issuer.clone(), says.clone());
    let router = axum::Router::new().route("/.well-known/openid-configuration", get(move || async move { Json(about) })).route("/keys", get(move || async move { Json(keys) })).route(
        "/token",
        post(move |body: String| async move {
            let says = answers.lock().clone();
            // PKCE: only who started the sign-in knows what the challenge was made of.
            let verifier = body.split('&').find_map(|p| p.strip_prefix("code_verifier=")).unwrap_or_default();
            if base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier)) != says.challenge {
                return (StatusCode::BAD_REQUEST, Json(json!({"error": "invalid_grant"})));
            }
            let person = StandardClaims::new(SubjectIdentifier::new(says.subject)).set_email(Some(EndUserEmail::new(says.email))).set_email_verified(Some(says.checked));
            let now = chrono::Utc::now();
            let claims = CoreIdTokenClaims::new(IssuerUrl::new(at).unwrap(), vec![Audience::new("invariant".into())], now + chrono::Duration::minutes(5), now, person, EmptyAdditionalClaims {})
                .set_nonce(Some(Nonce::new(says.nonce)));
            let token = CoreIdToken::new(claims, &*key, CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256, None, None).unwrap();
            (StatusCode::OK, Json::<Value>(json!({"access_token": "a", "token_type": "Bearer", "id_token": token.to_string()})))
        }),
    );
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (issuer, says)
}

/// Goes to the provider and comes back.
async fn sign_in(auth: &Auth, says: &Mutex<Says>, subject: &str, email: &str, checked: bool, honest: bool) -> Result<Who, Refused> {
    let oidc = auth.oidc().unwrap();
    let (url, state) = oidc.start(REDIRECT).await.unwrap();
    let asked: std::collections::HashMap<String, String> = reqwest::Url::parse(&url).unwrap().query_pairs().into_owned().collect();
    *says.lock() = Says { subject: subject.into(), email: email.into(), checked, nonce: if honest { asked["nonce"].clone() } else { "another".into() }, challenge: asked["code_challenge"].clone() };
    let person = oidc.finish(REDIRECT, &state, "code").await;
    // A state works once.
    assert!(matches!(oidc.finish(REDIRECT, &state, "code").await, Err(Refused::Failed)));
    auth.sign_in_as(&person?)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_provider_says_who_it_is_and_an_invitation_says_what_they_may() {
    let (issuer, says) = provider().await;
    let auth = Auth::open(None).unwrap();
    auth.use_oidc(Settings { issuer, client_id: "invariant".into(), client_secret: Some("s".into()), name: "Test".into(), trust_email: false });
    let refused = |r: Result<Who, Refused>| r.unwrap_err();

    assert_eq!(refused(sign_in(&auth, &says, "1", "ada@example.test", true, true).await), Refused::Unknown);
    auth.invite("ada@example.test", vec![Right::Read, Right::Query], "test").unwrap();
    assert_eq!(refused(sign_in(&auth, &says, "1", "ada@example.test", false, true).await), Refused::Unchecked);
    assert_eq!(refused(sign_in(&auth, &says, "1", "ada@example.test", true, false).await), Refused::Failed);

    let first = sign_in(&auth, &says, "1", "Ada@example.test", true, true).await.unwrap_or_else(|e| panic!("{e:?}"));
    let session = auth.session(&first).unwrap();
    assert_eq!((session.scopes.clone(), session.login.as_deref()), (vec![Right::Read, Right::Query], Some("ada@example.test")));
    // The provider's name for them counts from now on: a new address is still them, and somebody
    // else who is given the old address is not.
    assert!(sign_in(&auth, &says, "1", "ada@new.example.test", true, true).await.is_ok());
    assert_eq!(refused(sign_in(&auth, &says, "2", "ada@example.test", true, true).await), Refused::Unknown);
    assert_eq!(auth.accounts().len(), 1);
}
