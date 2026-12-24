//! How passwords and API keys are stored, and where they may be sent.

use invariant_engine::app::App;
use invariant_engine::llm::{LlmHub, ProviderConfig, ProviderKind};
use invariant_query::secret_file::{SecretFile, SecretKey, write_private};
use invariant_query::sources::{SourceConfig, SourceSecrets};
use invariant_semantic::model::SourceKind;
use invariant_state::State;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

type Values = BTreeMap<String, String>;

fn key(byte: u8) -> Option<SecretKey> {
    Some(SecretKey::parse(&format!("{byte:02x}").repeat(32)).unwrap())
}

fn state(dir: &Path) -> Arc<State> {
    Arc::new(State::open(dir).unwrap())
}

fn open(state: &Arc<State>, name: &str, key: Option<SecretKey>) -> (SecretFile, Values) {
    SecretFile::open(state.clone(), name, key).unwrap()
}

/// What is stored, as it is stored.
fn text(state: &State, name: &str) -> String {
    String::from_utf8(state.get(name).unwrap().unwrap()).unwrap()
}

fn password(value: &str) -> Values {
    Values::from([("password".into(), value.into())])
}

#[test]
fn a_key_is_32_random_bytes() {
    assert!(SecretKey::parse(" AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\n").is_ok());
    assert!(SecretKey::parse(&"0a".repeat(32)).is_ok());
    for bad in ["", "password", "AAAA", &"0a".repeat(31)] {
        assert!(SecretKey::parse(bad).is_err(), "{bad}");
    }
}

const NAME: &str = "secrets.json";

#[test]
fn readable_credentials_are_encrypted_once_there_is_a_key() {
    let dir = tempfile::tempdir().unwrap();
    let at = state(dir.path());
    open(&at, NAME, None).0.save(&password("hunter2"), false).unwrap();
    assert!(text(&at, NAME).contains("hunter2"));

    let (_, read) = open(&at, NAME, key(1));
    assert_eq!(read, password("hunter2"));
    assert!(!text(&at, NAME).contains("hunter2") && !text(&at, NAME).contains("password"));
    let (file, read) = open(&at, NAME, key(1));
    assert!(read == password("hunter2") && !file.locked());
}

#[test]
fn without_their_key_credentials_stay_as_they_are() {
    let dir = tempfile::tempdir().unwrap();
    let at = state(dir.path());
    open(&at, NAME, key(1)).0.save(&password("old"), false).unwrap();
    let before = text(&at, NAME);
    for wrong in [None, key(2)] {
        let (file, read) = open(&at, NAME, wrong);
        assert!(read.is_empty() && file.locked());
        file.save(&Values::new(), true).unwrap();
        assert_eq!(text(&at, NAME), before);
    }
    assert_eq!(open(&at, NAME, key(1)).1, password("old"));

    // New credentials need the place; the old ones are kept beside it.
    let (file, _) = open(&at, NAME, key(2));
    file.save(&password("new"), false).unwrap();
    assert!(!file.locked());
    assert_eq!(open(&at, NAME, key(2)).1, password("new"));
    assert!(at.names("secrets.locked-").unwrap().iter().any(|n| text(&at, n) == before));
}

#[test]
fn changed_or_exchanged_credentials_are_not_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let at = state(dir.path());
    open(&at, NAME, key(1)).0.save(&password("x"), false).unwrap();
    at.put("llm-keys.json", text(&at, NAME).as_bytes()).unwrap();
    assert!(open(&at, "llm-keys.json", key(1)).0.locked());
}

#[cfg(unix)]
#[test]
fn only_the_owner_may_read_it() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("secrets.json");
    std::fs::write(&p, "{}").unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
    write_private(&p, b"x").unwrap();
    assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn model_keys_are_encrypted_too() {
    let dir = tempfile::tempdir().unwrap();
    let at = Some(dir.path().to_path_buf());
    let hub = LlmHub::open_with(at.clone(), key(1)).unwrap();
    hub.configure(ProviderConfig { kind: ProviderKind::Anthropic, enabled: true, model: "m".into(), endpoint: None, default: false }, Some("sk-visible".into())).unwrap();
    assert!(!text(&state(dir.path()), "llm-keys.json").contains("sk-visible"));
    let set = |h: &LlmHub| h.providers().iter().any(|p| p.key_set);
    assert!(set(&LlmHub::open_with(at.clone(), key(1)).unwrap()));
    let lost = LlmHub::open_with(at, None).unwrap();
    assert!(!set(&lost) && lost.key_file().locked());
}

fn source(settings: &[(&str, &str)]) -> SourceConfig {
    SourceConfig {
        id: "shop".into(),
        kind: SourceKind::Postgres,
        title: "Shop".into(),
        domain: "default".into(),
        schema_domains: BTreeMap::new(),
        schemas: vec![],
        selected_tables: None,
        excluded_columns: vec![],
        settings: settings.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
    }
}

/// Otherwise whoever may change a source could have its password sent to a server of their own.
#[tokio::test]
async fn a_password_is_only_sent_where_it_was_entered_for() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(Some(dir.path()), "https://kg.test/").unwrap();
    let secret = |v: &str| Some(SourceSecrets { values: password(v) });
    // Nothing listens there: it is saved, and not connected.
    let here = [("host", "127.0.0.1"), ("port", "1"), ("user", "reader")];
    app.upsert_source(source(&here), secret("first")).await.unwrap();

    for moved in [[("host", "localhost"), ("port", "1"), ("user", "reader")], [("host", "127.0.0.1"), ("port", "2"), ("user", "reader")]] {
        for nothing in [None, secret("")] {
            let refused = app.upsert_source(source(&moved), nothing).await.unwrap_err().to_string();
            assert!(refused.contains("again"), "{refused}");
        }
    }
    let mut unprotected = here.to_vec();
    unprotected.push(("tls", "off"));
    assert!(app.upsert_source(source(&unprotected), None).await.is_err());
    assert_eq!(app.source_configs()[0].settings.get("port").unwrap(), "1", "a refused change is not saved");

    // What says nothing about the address needs no password.
    let mut same = here.to_vec();
    same[2].1 = "someone";
    same.push(("tls", "auto"));
    assert_eq!(app.upsert_source(source(&same), None).await.unwrap().secrets_set, ["password"]);
    app.upsert_source(source(&unprotected), secret("second")).await.unwrap();
    let stored = text(&state(dir.path()), NAME);
    assert!(stored.contains("second") && !stored.contains("first"));
}
