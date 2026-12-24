use super::*;
use crate::sessions::{WHO, Who};
use serde_json::json;
use tower_sessions::session::{Id, Record};
use tower_sessions::session_store::SessionStore;

fn at(p: &std::path::Path) -> Auth {
    Auth::open(Some(p.join("users.db"))).unwrap()
}

/// An account with a password, signed in.
fn person(a: &Auth, address: &str, scopes: Vec<Scope>) -> Who {
    let (_, link) = a.invite(address, scopes, "test").unwrap();
    a.use_link(&link, None, address, "hash".into()).unwrap()
}

fn approve(a: &Auth, by: &TokenRecord, scopes: Vec<Scope>) -> (String, TokenResponse) {
    let client = a.register_client("Assistant", vec!["https://client.test/cb".into()]).unwrap().client_id;
    let verifier = "v".repeat(43);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
    let code = a.create_code(&client, "https://client.test/cb", &challenge, scopes, by, None).unwrap();
    let tokens = a.exchange_code(&code, &client, "https://client.test/cb", &verifier).unwrap();
    (client, tokens)
}

#[test]
fn pkce_flow_and_revocation() {
    let a = Auth::open(None).unwrap();
    let admin = a.issue("admin", vec![Scope::Admin], "test", None, "app").unwrap();
    let rec = a.check(&admin.token).unwrap();
    let c = a.register_client("Test", vec!["http://localhost:3000/cb".into()]).unwrap();
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
    let code = a.create_code(&c.client_id, "http://localhost:3000/cb", &challenge, vec![Scope::Read, Scope::Query], &rec, None).unwrap();
    assert!(a.exchange_code(&code, &c.client_id, "http://localhost:3000/cb", "wrong").is_err());
    let code = a.create_code(&c.client_id, "http://localhost:3000/cb", &challenge, vec![Scope::Read], &rec, None).unwrap();
    let t = a.exchange_code(&code, &c.client_id, "http://localhost:3000/cb", verifier).unwrap();
    let tr = a.check(&t.access_token).unwrap();
    assert!(tr.allows(Scope::Read) && !tr.allows(Scope::Query));
    assert!(a.check(&t.refresh_token).is_none(), "refresh tokens are not bearer tokens");
    let t2 = a.refresh(&t.refresh_token, &c.client_id).unwrap();
    assert!(a.check(&t.access_token).is_none(), "rotation revokes the old access token");
    a.revoke(&a.check(&t2.access_token).unwrap().id).unwrap();
    assert!(a.check(&t2.access_token).is_none());
    assert!(a.refresh(&t2.refresh_token, &c.client_id).is_err(), "revoking access revokes its refresh token");
}

#[test]
fn a_session_has_the_rights_the_account_has_now() {
    let a = Auth::open(None).unwrap();
    let who = person(&a, "p@example.com", vec![Scope::Read, Scope::Query]);
    let held = a.session(&who).unwrap();
    let (client, assistant) = approve(&a, &held, vec![Scope::Read, Scope::Query]);
    a.set_rights(&who.account, vec![Scope::Read]).unwrap();
    assert_eq!(a.session(&who).unwrap().scopes, vec![Scope::Read]);
    assert!(!a.check(&assistant.access_token).unwrap().allows(Scope::Query));
    assert!(!a.still(&held), "what was opened with more rights ends");
    a.remove_account(&who.account).unwrap();
    assert!(a.session(&who).is_none() && a.check(&assistant.access_token).is_none());
    assert!(a.refresh(&assistant.refresh_token, &client).is_err());
}

#[test]
fn a_new_password_ends_what_was_there_before() {
    let a = Auth::open(None).unwrap();
    let old = person(&a, "p@example.com", vec![Scope::Read]);
    let (client, assistant) = approve(&a, &a.session(&old).unwrap(), vec![Scope::Read]);
    let (_, link) = a.renew_link(&old.account).unwrap();
    assert!(a.session(&old).is_some(), "asking for a link changes nothing yet");
    let by_link = a.use_link(&link, None, "P", "other".into()).unwrap();
    assert!(a.session(&old).is_none() && a.refresh(&assistant.refresh_token, &client).is_err());
    assert!(a.session(&by_link).is_some());
    assert!(a.signed_in(&old.account, "hash").is_err(), "the password that was checked is no longer the one");

    assert!(a.change_password(&old.account, "hash", "third".into()).is_err());
    let changed = a.change_password(&old.account, "other", "third".into()).unwrap();
    assert!(a.session(&by_link).is_none() && a.session(&changed).is_some());
}

#[test]
fn a_reset_link_lasts_a_day_and_an_invitation_a_week() {
    let a = Auth::open(None).unwrap();
    let days = |a: &Auth| {
        let until = a.read().links.last().unwrap().expires_at.clone();
        (chrono::DateTime::parse_from_rfc3339(&until).unwrap().with_timezone(&chrono::Utc) - chrono::Utc::now()).num_hours()
    };
    let (account, link) = a.invite("p@example.com", vec![Scope::Read], "test").unwrap();
    assert!((167..=168).contains(&days(&a)));
    a.use_link(&link, None, "P", "hash".into()).unwrap();
    a.renew_link(&account.id).unwrap();
    assert!((23..=24).contains(&days(&a)));
}

#[test]
fn signing_up_gives_no_access_until_somebody_lets_them_in() {
    let a = Auth::open(None).unwrap();
    assert!(a.sign_up("eve@example.com", "Eve", "hash".into()).is_err(), "nobody is there to let them in");
    person(&a, "admin@example.com", vec![Scope::Admin]);

    assert!(a.sign_up("New@Example.com", "New", "hash".into()).unwrap());
    assert!(!a.sign_up("new@example.com", "Other", "other".into()).unwrap(), "an address is taken once, and nothing says so");
    assert!(!a.sign_up("admin@example.com", "Other", "other".into()).unwrap());
    let new = a.accounts().into_iter().find(|x| x.email == "new@example.com").unwrap();
    assert!(new.waits() && new.password.as_deref() == Some("hash"));
    assert_eq!(a.signed_in(&new.id, "hash").unwrap(), None);
    assert!(a.session(&Who { account: new.id.clone(), epoch: new.epoch }).is_none());
    assert!(a.renew_link(&new.id).is_err() && a.invite("new@example.com", vec![Scope::Read], "test").is_err());

    a.set_rights(&new.id, vec![Scope::Read]).unwrap();
    let who = a.signed_in(&new.id, "hash").unwrap().unwrap();
    assert_eq!(a.session(&who).unwrap().scopes, vec![Scope::Read]);
}

/// Somebody may sign up with an address that is not theirs.
#[test]
fn the_provider_takes_an_address_back_from_whoever_signed_up_with_it() {
    let a = Auth::open(None).unwrap();
    person(&a, "admin@example.com", vec![Scope::Admin]);
    a.sign_up("ada@example.com", "Mallory", "hash".into()).unwrap();
    let ada = oidc::Person { identity: "issuer ada".into(), email: "ada@example.com".into(), name: Some("Ada".into()) };
    assert_eq!(a.sign_in_as(&ada), Err(oidc::Refused::Waiting));
    let account = a.accounts().into_iter().find(|x| x.email == "ada@example.com").unwrap();
    assert!(account.password.is_none(), "the password of whoever signed up does not count");
    a.set_rights(&account.id, vec![Scope::Read]).unwrap();
    assert!(a.sign_in_as(&ada).is_ok());
}

#[test]
fn the_setup_closes_for_good() {
    let a = Auth::open(None).unwrap();
    let link = a.first_admin_link(None).unwrap();
    let who = a.use_link(&link, Some("me@example.com"), "Me", "hash".into()).unwrap();
    assert!(a.is_set_up() && a.first_admin_link(None).is_err());
    a.remove_account(&who.account).unwrap();
    assert!(a.is_set_up() && a.first_admin_link(Some("thief@example.com")).is_err());

    // An administrator who signs in through the identity provider closes it too.
    let dir = tempfile::tempdir().unwrap();
    let a = at(dir.path());
    a.first_admin_link(Some("boss@example.com")).unwrap();
    a.sign_in_as(&oidc::Person { identity: "issuer boss".into(), email: "boss@example.com".into(), name: None }).unwrap();
    assert!(at(dir.path()).is_set_up() && a.first_admin_link(Some("boss@example.com")).is_err());
}

#[test]
fn a_password_needs_eight_characters() {
    assert!(acceptable_password("seven77").is_err() && acceptable_password(&"x".repeat(1001)).is_err());
    assert!(acceptable_password("eight888").is_ok() && acceptable_password("password").is_ok(), "only the length counts");
    let hash = make_password_hash("correct horse battery").unwrap();
    assert!(hash.starts_with("$argon2id$") && is_password(Some(&hash), "correct horse battery"));
    assert!(!is_password(Some(&hash), "wrong") && !is_password(None, "wrong"));
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_are_kept_by_their_hash_and_end() {
    let dir = tempfile::tempdir().unwrap();
    let auth = std::sync::Arc::new(at(dir.path()));
    let store = sessions::Store(auth.clone());
    let who = Who { account: "a".into(), epoch: 0 };
    let day = tower_sessions::cookie::time::Duration::days(1);
    let mut record = Record { id: Id::default(), data: [(WHO.to_string(), json!(who))].into_iter().collect(), expiry_date: tower_sessions::cookie::time::OffsetDateTime::now_utc() + day };
    store.create(&mut record).await.unwrap();
    assert_eq!(store.load(&record.id).await.unwrap().unwrap().data, record.data);
    let stored = std::fs::read(dir.path().join("users.db")).unwrap();
    assert!(!String::from_utf8_lossy(&stored).contains(&record.id.to_string()) || String::from_utf8_lossy(&stored).contains("\"id\""));
    store.delete(&record.id).await.unwrap();
    assert!(store.load(&record.id).await.unwrap().is_none());
    record.expiry_date -= day + day;
    store.save(&record).await.unwrap();
    assert!(store.load(&record.id).await.unwrap().is_none(), "an ended session is not loaded");

    auth.record("signed_in", "one");
    auth.record("failed", "two");
    assert_eq!(at(dir.path()).events(10).unwrap().iter().map(|e| e.message.as_str()).collect::<Vec<_>>(), ["two", "one"]);
}

#[test]
fn an_assistant_goes_with_the_token_it_was_approved_with() {
    let a = Auth::open(None).unwrap();
    let issue = |days| a.issue("Program", vec![Scope::Read], "test", days, "app").unwrap();
    let (one, two) = (issue(None), issue(None));
    let (client, first) = approve(&a, &one.record, vec![Scope::Read]);
    let renewed = a.refresh(&first.refresh_token, &client).unwrap();
    let (_, other) = approve(&a, &two.record, vec![Scope::Read]);
    a.revoke(&one.record.id).unwrap();
    assert!(a.check(&renewed.access_token).is_none() && a.refresh(&renewed.refresh_token, &client).is_err());
    assert!(a.check(&other.access_token).is_some(), "the one with the same name stays");

    // A token that expires takes them along as well.
    let ended = issue(Some(-1));
    let client = a.register_client("Late", vec!["https://client.test/cb".into()]).unwrap().client_id;
    let verifier = "v".repeat(43);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
    let code = a.create_code(&client, "https://client.test/cb", &challenge, vec![Scope::Read], &ended.record, None).unwrap();
    assert!(a.exchange_code(&code, &client, "https://client.test/cb", &verifier).is_err());
}

#[test]
fn names_and_addresses_belong_to_one_person() {
    let a = Auth::open(None).unwrap();
    person(&a, "p@example.com", vec![Scope::Read]);
    assert!(a.invite("P@example.com", vec![Scope::Read], "test").is_err());
    let (_, link) = a.invite("q@example.com", vec![Scope::Read], "test").unwrap();
    assert!(a.use_link(&link, None, "P@EXAMPLE.com", "x".into()).is_err());
    assert!(a.use_link(&link, None, "Q", "x".into()).is_ok(), "a refused name does not use the link up");
    for bad in ["", "a", "@b", "a@", "a@b@c", "a b@c"] {
        assert!(email(bad).is_err(), "{bad}");
    }
}

/// `invariant account` runs beside the server, and neither may undo what the other did.
#[test]
fn two_processes_share_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let server = at(dir.path());
    let who = person(&server, "p@example.com", vec![Scope::Admin]);
    let (_, link) = at(dir.path()).renew_link(&who.account).unwrap();
    server.issue("Program", vec![Scope::Read], "test", None, "app").unwrap();
    assert!(server.session(&who).is_some());
    assert!(server.use_link(&link, None, "P", "new".into()).is_ok());
    assert_eq!(at(dir.path()).list().len(), 1);

    std::thread::scope(|t| {
        for _ in 0..4 {
            t.spawn(|| {
                let own = at(dir.path());
                for _ in 0..10 {
                    own.issue("n", vec![Scope::Read], "test", None, "app").unwrap();
                }
            });
        }
    });
    assert_eq!(server.list().len(), 41);
}

/// What holds for every way of storing users: the same people, rights and sessions come back,
/// two programs change them without undoing each other, and what fails changes nothing.
fn holds(open: impl Fn() -> Auth) {
    let one = open();
    let who = person(&one, "p@example.com", vec![Scope::Admin]);
    let program = one.issue("Program", vec![Scope::Read, Scope::Query], "test", None, "app").unwrap();
    let other = open();
    assert!(other.session(&who).is_some_and(|t| t.login.as_deref() == Some("p@example.com")));
    assert!(other.check(&program.token).is_some_and(|t| t.login.is_none()));
    other.set_rights(&who.account, vec![Scope::Read]).unwrap();
    assert_eq!(one.session(&who).unwrap().scopes, vec![Scope::Read]);
    assert!(
        one.change(|g| -> anyhow::Result<()> {
            g.accounts.clear();
            anyhow::bail!("no")
        })
        .is_err()
    );
    assert_eq!(open().accounts().len(), 1);
    one.remove_account(&who.account).unwrap();
    assert!(other.session(&who).is_none() && other.is_set_up() && other.accounts().is_empty() && other.check(&program.token).is_some());
}

#[test]
fn users_in_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    holds(|| at(dir.path()));
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(dir.path().join("users.db")).unwrap().permissions()) & 0o777, 0o600);
}

/// Needs an empty PostgreSQL to write into: `INVARIANT_TEST_PG_OWNER`.
#[tokio::test(flavor = "multi_thread")]
async fn users_in_postgres() {
    let Some(url) = std::env::var("INVARIANT_TEST_PG_OWNER").ok().filter(|u| !u.is_empty()) else {
        eprintln!("INVARIANT_TEST_PG_OWNER not set: skipping");
        return;
    };
    let (client, connection) = tokio_postgres::connect(&url, tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(connection);
    client
        .batch_execute("DROP TABLE IF EXISTS invariant_revision, invariant_workspaces, invariant_accounts, invariant_memberships, invariant_tokens, invariant_links, invariant_clients, invariant_settings, invariant_sessions, invariant_events")
        .await
        .unwrap();
    holds(|| Auth::open_postgres(&url).unwrap());
}

#[test]
fn an_unknown_right_gives_none() {
    let mut d = serde_json::Deserializer::from_str(r#"["query","everything","admin"]"#);
    assert_eq!(crate::known_scopes(&mut d).unwrap(), [Scope::Query, Scope::Admin]);
}
