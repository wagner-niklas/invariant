//! A server in memory, for the tests of the parts that answer requests.

use crate::auth::{Auth, Scope};
use crate::state::{AppState, Caller};
use invariant_engine::app::App;
use invariant_engine::llm::LlmHub;
use std::sync::Arc;

pub fn state() -> AppState {
    AppState {
        app: App::open(None, "https://kg.test/").unwrap(),
        auth: Arc::new(Auth::open(None).unwrap()),
        graph: Default::default(),
        plugins: Default::default(),
        llm: LlmHub::open(None).unwrap(),
        public_url: "https://invariant.test".into(),
        shared: true,
        closing: tokio::sync::watch::channel(false).1,
        started: std::time::Instant::now(),
        started_at: crate::auth::now(),
        postgres: None,
    }
}

pub fn caller(s: &AppState, scopes: Vec<Scope>) -> Caller {
    Caller(s.auth.issue("test", scopes, "test", None, "app").unwrap().record)
}
