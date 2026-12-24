use crate::auth::{Auth, SESSION, Scope, TokenRecord};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use invariant_auth::sessions::{WHO, Who};
use invariant_engine::app::App;
use invariant_engine::llm::LlmHub;
use invariant_engine::names::Sees;
use std::sync::Arc;
use tower_sessions::Session;

#[derive(Clone)]
pub struct AppState {
    pub app: Arc<App>,
    pub llm: Arc<LlmHub>,
    pub auth: Arc<Auth>,
    pub plugins: Arc<parking_lot::RwLock<crate::plugins::Links>>,
    pub graph: Arc<crate::graph_view::Cache>,
    /// Where this server is reachable, e.g. `http://localhost:8080` (no trailing slash).
    pub public_url: String,
    /// Whether other computers can reach this server.
    pub shared: bool,
    /// Turns true when the server stops; open event streams end then.
    pub closing: tokio::sync::watch::Receiver<bool>,
    pub started: std::time::Instant,
    pub started_at: String,
    /// Where PostgreSQL clients can connect, if they can.
    pub postgres: Option<Endpoint>,
}

impl AppState {
    pub fn resource_metadata_url(&self) -> String {
        format!("{}/.well-known/oauth-protected-resource/mcp", self.public_url)
    }
}

/// A uniform JSON error: `{"error": "...", "status": 400}`.
pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
    pub www_authenticate: Option<String>,
    validation: Option<invariant_semantic::shacl::ValidationReport>,
    skos: Option<Vec<invariant_semantic::skos::SkosViolation>>,
    problem: Option<invariant_query::writing::Problem>,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        ApiError { status, message: message.into(), www_authenticate: None, validation: None, skos: None, problem: None }
    }
    pub fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        let mut error = ApiError::bad(format!("{e:#}"));
        if let Some(failure) = e.downcast_ref::<invariant_semantic::shacl::ValidationFailure>() {
            error.validation = Some(failure.0.clone());
        }
        if let Some(failure) = e.downcast_ref::<invariant_semantic::skos::SkosFailure>() {
            error.skos = Some(failure.0.clone());
        }
        error.problem = e.downcast_ref::<invariant_query::writing::Problem>().cloned();
        error
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = serde_json::json!({"error": self.message, "status": self.status.as_u16()});
        if let Some(validation) = self.validation {
            body["validation"] = serde_json::json!(validation);
        }
        if let Some(skos) = self.skos {
            body["skos"] = serde_json::json!(skos);
        }
        if let Some(problem) = self.problem {
            body["problem"] = serde_json::json!(problem);
        }
        let mut r = (self.status, axum::Json(body)).into_response();
        if let Some(w) = self.www_authenticate
            && let Ok(v) = HeaderValue::from_str(&w)
        {
            r.headers_mut().insert(header::WWW_AUTHENTICATE, v);
        }
        r
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

/// The caller: who holds the token or the session of a request.
#[derive(Clone)]
pub struct Caller(pub TokenRecord);

impl Caller {
    pub fn require(&self, s: Scope) -> ApiResult<()> {
        if self.0.allows(s) { Ok(()) } else { Err(ApiError::new(StatusCode::FORBIDDEN, format!("this token lacks the \"{}\" scope", s.as_str()))) }
    }
    /// The engine for queries of this caller: except for administrators, secret columns do
    /// not exist for them.
    pub fn engine(&self, app: &invariant_engine::app::App) -> invariant_query::hybrid::HybridEngine {
        app.engine_for(self.sees()).asked_by(&self.who()).on_behalf_of(self.0.login.as_deref())
    }
    pub fn sees(&self) -> Sees {
        if self.0.allows(Scope::Admin) { Sees::All } else { Sees::Open }
    }
    /// The name recorded as reviewer or author. Only somebody who signed in is recorded as a
    /// person; a token that decides is a process, whatever it is called.
    pub fn who(&self) -> String {
        let kind = match self.0.origin.as_str() {
            SESSION => "human",
            o if o.starts_with("oauth:") => "agent",
            _ => "process",
        };
        format!("{kind}:{}", self.0.name)
    }
}

pub fn bearer(parts: &Parts) -> Option<String> {
    let h = parts.headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, value) = h.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") { Some(value.trim().to_string()) } else { None }
}

/// The one way a request says who sends it: a token in the `Authorization` header, or else the
/// session cookie of a browser.
async fn identify(parts: &Parts, state: &AppState) -> Option<Caller> {
    if parts.headers.contains_key(header::AUTHORIZATION) {
        return bearer(parts).and_then(|secret| state.auth.check(&secret)).map(Caller);
    }
    let session = parts.extensions.get::<Session>()?;
    let who = session.get::<Who>(WHO).await.ok().flatten()?;
    state.auth.session(&who).map(Caller)
}

impl FromRequestParts<AppState> for Caller {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        if let Some(known) = parts.extensions.get::<Caller>() {
            return Ok(known.clone());
        }
        identify(parts, state).await.ok_or_else(|| {
            let message = if parts.headers.contains_key(header::AUTHORIZATION) { "the token is unknown, expired or revoked" } else { "sign in, or send Authorization: Bearer <token>" };
            let mut e = ApiError::new(StatusCode::UNAUTHORIZED, message);
            e.www_authenticate = Some(format!("Bearer resource_metadata=\"{}\"", state.resource_metadata_url()));
            e
        })
    }
}

/// What a request changes counts as changed by whoever sent it, so that owners are asked.
pub async fn in_their_name(axum::extract::State(s): axum::extract::State<AppState>, request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let (mut parts, body) = request.into_parts();
    let caller = identify(&parts, &s).await;
    let person = caller
        .as_ref()
        .map(|c| {
            let is = s.auth.person(&c.0);
            invariant_engine::owners::Person { email: is.email, admin: is.admin }
        })
        .unwrap_or_default();
    let name = caller.as_ref().map(Caller::who);
    if let Some(c) = caller {
        parts.extensions.insert(c);
    }
    let run = invariant_query::person::acting(person, next.run(axum::extract::Request::from_parts(parts, body)));
    match name {
        Some(name) => invariant_query::receipt::for_user(name, run).await,
        None => run.await,
    }
}

/// Where PostgreSQL clients connect, as the app tells people.
#[derive(Clone, Copy, serde::Serialize)]
pub struct Endpoint {
    pub port: u16,
    /// Only programs on this machine can reach it.
    pub here_only: bool,
    pub encrypted: bool,
}
