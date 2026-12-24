//! Over HTTP, as a browser and a program do it.

use crate::auth::Scope;
use crate::state::AppState;
use crate::testing::state;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const GOOD: &str = "correct horse battery";

/// A running server, and where it is.
async fn serve(s: AppState) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    let routes = crate::web::guarded(crate::api_routes().into_router(), &s).with_state(s);
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    at
}

/// A browser: it keeps the cookie it is given, and names where a request comes from.
struct Browser {
    at: String,
    cookie: String,
}

impl Browser {
    fn new(at: &str) -> Browser {
        Browser { at: at.into(), cookie: String::new() }
    }

    async fn send(&mut self, method: Method, path: &str, body: Value, site: &str) -> (StatusCode, Value) {
        let mut r = reqwest::Client::new().request(method, format!("{}{path}", self.at)).header("sec-fetch-site", site).json(&body);
        if !self.cookie.is_empty() {
            r = r.header("cookie", &self.cookie);
        }
        let r = r.send().await.unwrap();
        if let Some(set) = r.headers().get("set-cookie") {
            let set = set.to_str().unwrap();
            let value = set.split(';').next().unwrap();
            // The answer that takes a cookie away has nothing to protect.
            if !value.ends_with('=') {
                assert!(set.contains("HttpOnly") && set.contains("SameSite=Lax"), "{set}");
            }
            self.cookie = if value.ends_with('=') { String::new() } else { value.to_string() };
        }
        let status = r.status();
        (status, r.json().await.unwrap_or_default())
    }

    async fn post(&mut self, path: &str, body: Value) -> (StatusCode, Value) {
        self.send(Method::POST, path, body, "same-origin").await
    }

    async fn get(&mut self, path: &str) -> (StatusCode, Value) {
        self.send(Method::GET, path, Value::Null, "same-origin").await
    }
}

/// The administrator of a new server, signed in.
async fn admin(s: &AppState, at: &str) -> Browser {
    let link = s.auth.first_admin_link(Some("owner@example.com")).unwrap();
    let mut b = Browser::new(at);
    let (status, why) = b.post("/api/auth/password", json!({"link": link, "name": "Owner", "password": GOOD})).await;
    assert_eq!(status, StatusCode::OK, "{why}");
    b
}

#[tokio::test(flavor = "multi_thread")]
async fn the_setup_link_works_once_and_signs_in_with_a_cookie() {
    let s = state();
    let at = serve(s.clone()).await;
    let mut stranger = Browser::new(&at);
    assert_eq!(stranger.post("/api/auth/sign-up", json!({"email": "a@example.com", "name": "A", "password": GOOD})).await.0, StatusCode::BAD_REQUEST, "nobody can claim a new install by signing up");

    let old = s.auth.first_admin_link(Some("owner@example.com")).unwrap();
    let link = s.auth.first_admin_link(Some("owner@example.com")).unwrap();
    assert!(s.auth.link(&old).is_none(), "a restart replaces the link");
    let choose = |link: &str, password: &str| json!({"link": link, "email": "thief@example.com", "name": "Owner", "password": password});
    assert_eq!(stranger.post("/api/auth/password", choose(&link, "short")).await.0, StatusCode::BAD_REQUEST);
    let mut owner = Browser::new(&at);
    let (status, answer) = owner.post("/api/auth/password", choose(&link, GOOD)).await;
    assert_eq!((status, answer), (StatusCode::OK, json!({"signed_in": true})), "no secret for scripts");
    assert_eq!(stranger.post("/api/auth/password", choose(&link, GOOD)).await.0, StatusCode::NOT_FOUND);
    let me = owner.get("/api/me").await.1;
    assert_eq!((me["origin"].as_str(), me["email"].as_str()), (Some("session"), Some("owner@example.com")), "another address is not taken");
    assert_eq!(stranger.get("/api/me").await.0, StatusCode::UNAUTHORIZED);

    let signed = owner.cookie.clone();
    assert_eq!(owner.post("/api/auth/sign-out", json!({})).await.0, StatusCode::NO_CONTENT);
    let mut thief = Browser { at: at.clone(), cookie: signed };
    assert_eq!(thief.get("/api/me").await.0, StatusCode::UNAUTHORIZED, "a copied cookie ends with the sign-out");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_apps_own_pages_change_things_with_a_session() {
    let s = state();
    let at = serve(s.clone()).await;
    let mut owner = admin(&s, &at).await;
    let invite = json!({"email": "x@example.com", "scopes": ["admin"]});
    for site in ["cross-site", "same-site"] {
        assert_eq!(owner.send(Method::POST, "/api/accounts", invite.clone(), site).await.0, StatusCode::FORBIDDEN);
    }
    // Without the header of newer browsers, the origin says it.
    let http = reqwest::Client::new();
    let from = |origin: &str| http.post(format!("{at}/api/accounts")).header("cookie", &owner.cookie).header("origin", origin).json(&invite).send();
    assert_eq!(from("https://evil.example.com").await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(from("https://invariant.test").await.unwrap().status(), StatusCode::OK);
    assert_eq!(s.auth.accounts().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn guessing_is_slowed_down_and_says_nothing_about_accounts() {
    let s = state();
    let at = serve(s.clone()).await;
    admin(&s, &at).await;
    for address in ["owner@example.com", "nobody@example.com"] {
        let mut b = Browser::new(&at);
        for _ in 0..invariant_auth::Attempts::FREE {
            assert_eq!(b.post("/api/auth/sign-in", json!({"email": address, "password": "wrong"})).await.0, StatusCode::FORBIDDEN);
        }
        assert_eq!(b.post("/api/auth/sign-in", json!({"email": address, "password": GOOD})).await.0, StatusCode::TOO_MANY_REQUESTS);
    }
    s.auth.attempts.succeeded("owner@example.com");
    let mut b = Browser::new(&at);
    assert_eq!(b.post("/api/auth/sign-in", json!({"email": "OWNER@example.com", "password": GOOD})).await.0, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_up_invite_and_change_of_password() {
    let s = state();
    let at = serve(s.clone()).await;
    let mut owner = admin(&s, &at).await;

    // Signing up gives nothing until an administrator lets them in.
    let mut ann = Browser::new(&at);
    let ask = json!({"email": "ann@example.com", "name": "Ann", "password": GOOD});
    let first = ann.post("/api/auth/sign-up", ask.clone()).await;
    assert_eq!(first, ann.post("/api/auth/sign-up", ask).await, "the answer says nothing about the address");
    assert!(ann.cookie.is_empty());
    let sign_in = json!({"email": "ann@example.com", "password": GOOD});
    assert_eq!(ann.post("/api/auth/sign-in", sign_in.clone()).await.0, StatusCode::FORBIDDEN);
    let listed = owner.get("/api/accounts").await.1;
    assert!(!listed.to_string().contains("argon2"), "{listed}");
    let id = listed["accounts"].as_array().unwrap().iter().find(|a| a["asks"] == true).unwrap()["id"].as_str().unwrap().to_string();
    assert_eq!(owner.send(Method::PUT, &format!("/api/accounts/{id}"), json!({"scopes": ["read"]}), "same-origin").await.0, StatusCode::OK);
    assert_eq!(ann.post("/api/auth/sign-in", sign_in.clone()).await.0, StatusCode::OK);
    assert_eq!(ann.get("/api/accounts").await.0, StatusCode::FORBIDDEN);

    // Changing the password ends the other sessions.
    let mut other = Browser::new(&at);
    assert_eq!(other.post("/api/auth/sign-in", sign_in).await.0, StatusCode::OK);
    let change = |current: &str, new: &str| json!({"current": current, "password": new});
    assert_eq!(ann.post("/api/auth/change-password", change("wrong", "another long passphrase")).await.0, StatusCode::FORBIDDEN);
    assert_eq!(ann.post("/api/auth/change-password", change(GOOD, "short")).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(ann.post("/api/auth/change-password", change(GOOD, "another long passphrase")).await.0, StatusCode::OK);
    assert_eq!(ann.get("/api/me").await.0, StatusCode::OK);
    assert_eq!(other.get("/api/me").await.0, StatusCode::UNAUTHORIZED);

    // An invitation is a link that the person opens.
    let (status, invited) = owner.post("/api/accounts", json!({"email": "bob@example.com", "scopes": ["read", "query"]})).await;
    assert_eq!(status, StatusCode::OK);
    let link = invited["link"].as_str().unwrap().split_once("#link=").unwrap().1.to_string();
    let mut bob = Browser::new(&at);
    assert_eq!(bob.post("/api/auth/password", json!({"link": link, "name": "Bob", "password": GOOD})).await.0, StatusCode::OK);
    assert_eq!(owner.send(Method::DELETE, &format!("/api/accounts/{id}"), Value::Null, "same-origin").await.0, StatusCode::OK);
    assert_eq!(ann.get("/api/me").await.0, StatusCode::UNAUTHORIZED, "removed means out at once");

    let events = owner.get("/api/auth/events").await.1.to_string();
    for kind in ["signed_up", "failed", "rights", "signed_in", "password", "invited", "removed"] {
        assert!(events.contains(kind), "{kind} is missing: {events}");
    }
    assert!(!events.contains(GOOD));
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_up_can_be_switched_off_and_needs_this_machine_without_https() {
    let s = state();
    s.auth.close_sign_up();
    let at = serve(s.clone()).await;
    let ask = json!({"email": "ann@example.com", "name": "Ann", "password": GOOD});
    assert_eq!(Browser::new(&at).post("/api/auth/sign-up", ask).await.0, StatusCode::FORBIDDEN);

    let at = serve(AppState { public_url: "http://localhost:8080".into(), ..state() }).await;
    let sent = |host: &str| reqwest::Client::new().post(format!("{at}/api/auth/sign-in")).header("host", host).json(&json!({"email": "a@example.com", "password": "x"})).send();
    let elsewhere = sent("192.168.1.20:8080").await.unwrap();
    assert!(elsewhere.text().await.unwrap().contains("HTTPS"));
    assert!(sent("localhost:8080").await.unwrap().text().await.unwrap().contains("wrong"));
}

/// Who decides is recorded as a person only if a person signed in.
#[tokio::test(flavor = "multi_thread")]
async fn a_token_is_not_recorded_as_a_person() {
    let s = state();
    let program = crate::testing::caller(&s, vec![Scope::Review]);
    assert_eq!(program.who(), "process:test");
    let link = s.auth.first_admin_link(Some("owner@example.com")).unwrap();
    let who = s.auth.use_link(&link, None, "Owner", "hash".into()).unwrap();
    assert_eq!(crate::state::Caller(s.auth.session(&who).unwrap()).who(), "human:Owner");
}
