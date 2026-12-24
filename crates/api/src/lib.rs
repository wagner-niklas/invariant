//! The HTTP side: the API of the app, sign-in, SPARQL and graph store protocols, and addresses
//! that answer as pages or as RDF. MCP and the PostgreSQL protocol sit beside it.

// A handler's error is the answer it gives, a whole response. Boxing it would gain nothing here.
#![allow(clippy::result_large_err)]

pub mod accounts;
pub mod api;
pub mod auth;
pub mod discovery_api;
pub mod graph_view;
pub mod iri;
pub mod oauth;
pub mod oidc;
pub mod openapi;
pub mod pages_api;
pub mod plugins;
pub mod protocol;
pub mod state;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod web;

pub use web::{guarded, is_ui_route, keep_warm, serve_pages};

use axum::response::IntoResponse;

/// The API of the app, which `openapi.json` describes. MCP, OAuth, SPARQL and the PostgreSQL
/// protocol have standards of their own that describe them.
pub fn api_routes() -> openapi::Api {
    accounts::routes().merge(api::routes()).merge(pages_api::routes()).merge(discovery_api::routes()).merge(plugins::routes()).route("/api/openapi.json", openapi::get(contract))
}

async fn contract(c: state::Caller) -> state::ApiResult<axum::response::Response> {
    c.require(auth::Scope::Read)?;
    static DOCUMENT: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    Ok(axum::Json(DOCUMENT.get_or_init(|| api_routes().document())).into_response())
}
