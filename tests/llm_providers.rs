//! Choosing a provider: the default one, and the models a provider lists.
use invariant_engine::llm::{LlmHub, PROVIDERS, ProviderConfig, ProviderKind};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn config(kind: ProviderKind, enabled: bool) -> ProviderConfig {
    ProviderConfig { kind, enabled, model: "m".into(), endpoint: None, default: false }
}

fn default_of(hub: &LlmHub) -> Option<ProviderKind> {
    let all = hub.providers();
    assert_eq!(all.len(), PROVIDERS.len());
    assert!(all.iter().skip(1).all(|p| !p.default), "only the first may be the default");
    all.first().filter(|p| p.default).map(|p| p.kind)
}

#[test]
fn every_provider_is_found_by_its_names() {
    for d in PROVIDERS {
        let json = serde_json::to_value(d.kind).unwrap();
        assert_eq!(ProviderKind::parse(d.slug), Some(d.kind));
        assert_eq!(ProviderKind::parse(json.as_str().unwrap()), Some(d.kind));
    }
    assert_eq!(ProviderKind::parse("nope"), None);
}

#[test]
fn default_provider_is_kept_and_falls_back() {
    let dir = std::env::temp_dir().join(format!("invariant-llm-{}", uuid::Uuid::now_v7()));
    let hub = LlmHub::open(Some(dir.clone())).unwrap();
    assert_eq!(default_of(&hub), None);
    assert!(hub.set_default(ProviderKind::OpenAi).is_err(), "a provider that is not ready cannot be the default");

    hub.configure(config(ProviderKind::Local, true), None).unwrap();
    assert_eq!(default_of(&hub), Some(ProviderKind::Local), "the only ready provider is the default");
    hub.configure(config(ProviderKind::OpenRouter, true), Some("test-key".into())).unwrap();
    hub.set_default(ProviderKind::OpenRouter).unwrap();

    // Changing its settings, or restarting, keeps the choice.
    hub.configure(config(ProviderKind::OpenRouter, true), None).unwrap();
    let hub = LlmHub::open(Some(dir.clone())).unwrap();
    assert_eq!(default_of(&hub), Some(ProviderKind::OpenRouter));

    // Turned off, another one steps in; turned on again, it is back.
    hub.configure(config(ProviderKind::OpenRouter, false), None).unwrap();
    assert_eq!(default_of(&hub), Some(ProviderKind::Local));
    hub.configure(config(ProviderKind::OpenRouter, true), None).unwrap();
    assert_eq!(default_of(&hub), Some(ProviderKind::OpenRouter));
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn lists_models_from_an_endpoint_that_is_not_stored_yet() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = vec![0; 4096];
        let n = socket.read(&mut buf).await.unwrap();
        let body = r#"{"data":[{"id":"old","created":1},{"id":"new","created":2,"name":"New","context_length":8192},{"id":"pictures","created":3,"architecture":{"output_modalities":["image"]}}]}"#;
        socket.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        String::from_utf8_lossy(&buf[..n]).to_string()
    });
    let hub = LlmHub::open(None).unwrap();
    let models = hub.models(ProviderKind::Local, None, Some(endpoint)).await.unwrap();
    assert_eq!(models.iter().map(|m| (m.id.as_str(), m.name.as_str(), m.context)).collect::<Vec<_>>(), [("new", "New", Some(8192)), ("old", "old", None)]);
    assert!(server.await.unwrap().starts_with("GET /v1/models "));

    let error = hub.models(ProviderKind::OpenAi, None, None).await.unwrap_err().to_string();
    assert!(error.contains("needs an API key"), "{error}");
    assert!(hub.models(ProviderKind::Local, None, Some("file:///etc/passwd".into())).await.is_err());
}

#[tokio::test]
async fn a_compatible_service_takes_a_url_and_keeps_its_key_to_that_url() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    // Answers with the credentials it was sent as the only model.
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut socket, _)) = listener.accept().await {
            let (mut request, mut buf) = (String::new(), [0u8; 4096]);
            while !request.contains("\r\n\r\n") {
                let n = socket.read(&mut buf).await.unwrap();
                request.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
            let sent = request.lines().find_map(|l| l.strip_prefix("authorization: ")).unwrap_or("none");
            let body = serde_json::json!({"data": [{"id": sent}]}).to_string();
            let reply = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
    });

    let kind = ProviderKind::OpenAiCompatible;
    let hub = LlmHub::open(None).unwrap();
    let at = |e: &str| ProviderConfig { endpoint: Some(e.into()), ..config(kind, true) };
    assert!(hub.configure(config(kind, true), None).unwrap_err().to_string().contains("needs a URL"));
    assert!(hub.models(kind, None, None).await.unwrap_err().to_string().contains("needs a URL"));

    hub.configure(at(&endpoint), Some("secret".into())).unwrap();
    assert_eq!(default_of(&hub), Some(kind));
    assert_eq!(hub.models(kind, None, None).await.unwrap()[0].id, "Bearer secret");
    let elsewhere = endpoint.replace("127.0.0.1", "localhost");
    assert_eq!(hub.models(kind, None, Some(elsewhere.clone())).await.unwrap()[0].id, "none", "a stored key stays with its URL");

    hub.configure(at(&format!("{endpoint}/")), None).unwrap();
    assert!(hub.providers()[0].key_set, "the same URL keeps the key");
    hub.configure(at(&elsewhere), None).unwrap();
    assert!(!hub.providers()[0].key_set, "a new URL drops it");
}
