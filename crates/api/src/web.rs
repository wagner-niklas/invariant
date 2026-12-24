//! How the parts of the HTTP side are put together.

use crate::auth::on_this_machine;
use crate::state::{self, AppState};
use crate::{api_routes, graph_view, iri, oauth, protocol};
use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use invariant_auth::sessions::{SESSION_DAYS, Store};
use invariant_engine::app::App;
use std::sync::Arc;
use tower_sessions::cookie::SameSite;
use tower_sessions::cookie::time::Duration;
use tower_sessions::{Expiry, SessionManagerLayer};

/// Every route of the server. `beside` are routes of other protocols, `asset` gives a file of
/// the web app by its path.
/// Sessions and what protects them, around routes that ask who is calling.
pub fn guarded(routes: Router<AppState>, st: &AppState) -> Router<AppState> {
    let https = st.public_url.starts_with("https://");
    // With this prefix a browser takes the cookie only from this very host, over HTTPS.
    let name = if https { SECURE_COOKIE } else { COOKIE };
    let sessions = SessionManagerLayer::new(Store(st.auth.clone()))
        .with_name(name)
        .with_secure(https)
        .with_http_only(true)
        .with_same_site(SameSite::Lax)
        .with_path("/")
        .with_expiry(Expiry::OnInactivity(Duration::days(SESSION_DAYS)));
    routes.layer(middleware::from_fn_with_state(st.clone(), state::in_their_name)).layer(middleware::from_fn_with_state(st.clone(), own_requests)).layer(sessions)
}

const COOKIE: &str = "invariant_session";
const SECURE_COOKIE: &str = "__Host-invariant_session";

/// A browser sends the cookie along whoever asked for the request. Only what the app itself asks
/// for may change something.
async fn own_requests(State(s): State<AppState>, req: Request, next: Next) -> Response {
    let signing_in = req.uri().path().starts_with("/api/auth/");
    let headers = req.headers();
    let cookie = headers.get_all(header::COOKIE).iter().filter_map(|c| c.to_str().ok()).any(|c| c.contains(COOKIE));
    let changes = !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    if changes && !headers.contains_key(header::AUTHORIZATION) && (cookie || signing_in) && !from_here(headers, &s.public_url, cookie) {
        return refuse("This request did not come from Invariant's own pages.");
    }
    // Without HTTPS, passwords and sessions stay on this machine.
    if signing_in && s.public_url.starts_with("http://") {
        let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
        if host.is_some_and(|h| !on_this_machine(&format!("http://{h}"))) {
            return refuse("Signing in from another computer needs HTTPS. Set INVARIANT_PUBLIC_URL to the https:// address.");
        }
    }
    next.run(req).await
}

fn from_here(headers: &HeaderMap, public_url: &str, cookie: bool) -> bool {
    let value = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    if let Some(site) = value("sec-fetch-site") {
        return matches!(site, "same-origin" | "none");
    }
    match value("origin") {
        Some(origin) => public_url == origin || public_url.starts_with(&format!("{origin}/")),
        // Browsers name the origin of what they send; a program without a cookie is nobody's browser.
        None => !cookie,
    }
}

fn refuse(message: &str) -> Response {
    state::ApiError::new(StatusCode::FORBIDDEN, message).into_response()
}

pub fn serve_pages(st: AppState, beside: Router<AppState>, asset: impl Fn(&str) -> Response + Clone + Send + Sync + 'static) -> Router {
    let routes = api_routes()
        .into_router()
        .merge(beside)
        .merge(oauth::routes())
        .route("/vocab/invariant", axum::routing::get(iri::vocabulary))
        .route("/api/rdf", axum::routing::get(iri::resource_rdf))
        .merge(protocol::routes())
        .route("/healthz", axum::routing::get(|| async { "ok" }))
        .fallback(axum::routing::get(move |s: State<AppState>, uri: Uri, headers: HeaderMap| {
            let asset = asset.clone();
            async move {
                let path = uri.path();
                if iri::is_vocabulary_path(&s.app.ks.iris.base, path) {
                    return iri::vocabulary(headers).await;
                }
                if ["/api/", "/oauth/", "/.well-known/"].iter().any(|prefix| path.starts_with(prefix)) {
                    return StatusCode::NOT_FOUND.into_response();
                }
                if is_ui_route(path) && !iri::prefers_rdf(&headers) {
                    let mut response = asset("index.html");
                    response.headers_mut().insert(header::VARY, HeaderValue::from_static("Accept"));
                    return response;
                }
                let file = asset(path);
                if path != "/" && file.status() != StatusCode::NOT_FOUND {
                    return file;
                }
                iri::dereference(s.0, uri, headers).await
            }
        }));
    guarded(routes, &st).layer(middleware::from_fn(security_headers)).layer(tower_http::compression::CompressionLayer::new()).with_state(st)
}

/// Whether a path is a page of the web app, and not an address in the graph.
pub fn is_ui_route(path: &str) -> bool {
    matches!(
        path,
        "/" | "/sources"
            | "/tables"
            | "/relationships"
            | "/extraction"
            | "/linking"
            | "/domains"
            | "/concepts"
            | "/metrics"
            | "/results"
            | "/rules"
            | "/review"
            | "/search"
            | "/query"
            | "/graph"
            | "/ontology"
            | "/revisions"
            | "/export"
            | "/models"
            | "/access"
            | "/conformance"
            | "/entities"
            | "/asset"
            | "/resource"
            | "/authorize"
    )
}

async fn security_headers(req: Request, next: Next) -> Response {
    let mut r = next.run(req).await;
    let h = r.headers_mut();
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    if h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|c| c.starts_with("text/html")) {
        h.insert(
            "content-security-policy",
            HeaderValue::from_static("default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'"),
        );
    }
    r
}

/// Reads the graph view and the search index again after each change, so that nobody waits for
/// them on the first look. Waits until changes pause.
pub async fn keep_warm(app: Arc<App>, graph: Arc<graph_view::Cache>) {
    use tokio::sync::broadcast::error::RecvError;
    let mut events = app.events.subscribe();
    let mut done = None;
    loop {
        while let Ok(event) = tokio::time::timeout(std::time::Duration::from_secs(1), events.recv()).await {
            if matches!(event, Err(RecvError::Closed)) {
                return;
            }
        }
        let head = app.ks.head();
        if done != Some(head) {
            let (app, graph) = (app.clone(), graph.clone());
            let read = tokio::task::spawn_blocking(move || {
                graph.get(&app);
                app.current_index().map(|_| ())
            })
            .await;
            if let Ok(Err(e)) = read {
                tracing::warn!("search index: {e}");
            }
            done = Some(head);
        }
        if matches!(events.recv().await, Err(RecvError::Closed)) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    /// A page the server does not know is taken for an address in the graph.
    #[test]
    fn every_page_of_the_app_is_served() {
        let routes = include_str!("../../../apps/web/src/routeTree.gen.ts");
        let listed = routes.split("interface FileRoutesByFullPath {").nth(1).and_then(|rest| rest.split('}').next()).expect("the generated list of pages");
        let pages: Vec<&str> = listed.lines().filter_map(|line| line.trim().strip_prefix("'/")).filter_map(|line| line.split_once("':")).map(|(path, _)| path).collect();
        assert!(pages.len() > 20);
        for p in pages {
            let p = &format!("/{p}");
            assert!(super::is_ui_route(p), "{p} is missing in is_ui_route");
        }
    }
}
