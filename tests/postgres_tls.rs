//! Encrypted connections to a real PostgreSQL. Runs when INVARIANT_TEST_PG_TLS holds the URL of
//! a test server (without sslmode) and INVARIANT_TEST_PG_CA the file of its private CA. The
//! certificate must be made for the host name in the URL, `localhost`, and not for 127.0.0.1.

use invariant_engine::app::App;
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread")]
async fn postgres_connections_are_encrypted_and_checked() {
    let (Some(url), Some(ca)) = (std::env::var("INVARIANT_TEST_PG_TLS").ok(), std::env::var("INVARIANT_TEST_PG_CA").ok()) else {
        eprintln!("INVARIANT_TEST_PG_TLS or INVARIANT_TEST_PG_CA not set: skipping");
        return;
    };
    let app = App::open(None, "https://example.test/").unwrap();
    let connect = async |url: String, more: Value| {
        let mut settings = json!({"url": url});
        settings.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let st = app.upsert_source(serde_json::from_value(json!({"id": "pg", "kind": "postgres", "title": "pg", "domain": "pg", "settings": settings})).unwrap(), None).await.unwrap();
        if !st.connected {
            return Err(st.error.unwrap_or_default());
        }
        let source = app.engine.source("pg").unwrap();
        Ok(source.permissions().await.unwrap().warnings.join(" "))
    };
    // With the CA the server is known; the password exchange is bound to its certificate.
    assert_eq!(connect(url.clone() + "?channel_binding=require", json!({"tls_ca": ca})).await.map(|w| w.contains("encrypted")), Ok(false));
    assert!(connect(format!("{url}?sslmode=verify-full&sslrootcert={ca}"), json!({})).await.is_ok());
    assert!(connect(format!("{url}?sslmode=require&channel_binding=require"), json!({})).await.is_ok());
    // Without encryption there is nothing to bind to, so the two above were encrypted.
    assert!(connect(format!("{url}?sslmode=disable&channel_binding=require"), json!({})).await.is_err());
    // A public authority did not sign this one, and the certificate is for another name.
    let unknown = connect(url.clone(), json!({"tls": "verify"})).await.unwrap_err();
    assert!(unknown.contains("invalid peer certificate") && unknown.contains("CA certificate"), "{unknown}");
    let other = connect(url.replace("localhost", "127.0.0.1"), json!({"tls_ca": ca})).await.unwrap_err();
    assert!(other.contains("invalid peer certificate"), "{other}");
    let missing = connect(url.clone(), json!({"tls_ca": "/nowhere/ca.pem"})).await.unwrap_err();
    assert!(missing.contains("/nowhere/ca.pem"), "{missing}");
}
