//! Model Context Protocol over Streamable HTTP (`POST /mcp`, JSON responses). The protocol is the
//! official SDK's (`rmcp`); here is who may ask and what the tools answer.
//!
//! Since 2026-07-28 every request says in `_meta` which version it speaks, and nothing is
//! remembered between requests. Clients of earlier versions open with `initialize`; both kinds
//! are answered at the same address. No sessions are kept for either.
//!
//! Every tool is read-only and runs against the published revision only: agents see what
//! people approved, at the same moment SQL and SPARQL see it. Source credentials never pass
//! through here; SQL runs inside the server against read-only adapters.

mod discovery;
mod skills;
#[cfg(test)]
pub mod tests;
mod tools;

use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use invariant_api::state::{AppState, Caller};
use rmcp::model::{
    CacheScope, CallToolRequestParams, CallToolResponse, CallToolResult, DiscoverResult, GetSkillRequestParams, GetSkillResult, ListResourcesResult, ListSkillsResult, ListToolsResult,
    PaginatedRequestParams, ProtocolVersion, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, ServerCapabilities, ServerConfig,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager};
use rmcp::{ErrorData, ServerHandler};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::sync::Arc;
use tools::{call, tools};

/// How long a client may keep the list of tools. It changes with the server or the token.
const FRESH_MS: u64 = 300_000;
const MAX_TEXT: usize = 200_000;

/// Newest first. Since 2026-07-28 every request says in `_meta` which version it speaks, and
/// nothing is remembered between requests; earlier clients open with `initialize`. No sessions
/// are kept for either.
const VERSIONS: [ProtocolVersion; 4] = [ProtocolVersion::V_2026_07_28, ProtocolVersion::V_2025_11_25, ProtocolVersion::V_2025_06_18, ProtocolVersion::V_2025_03_26];

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new().route("/mcp", axum::routing::post(post).get(not_streaming).delete(not_streaming))
}

async fn not_streaming() -> Response {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")], "This server answers each POST with JSON and offers no server-initiated stream.").into_response()
}

fn origin_ok(s: &AppState, headers: &HeaderMap) -> bool {
    // DNS-rebinding protection: browsers send Origin; it must be this server or loopback.
    let Some(o) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else { return true };
    o == s.public_url || invariant_api::auth::on_this_machine(o)
}

async fn post(State(s): State<AppState>, known: Option<Extension<Caller>>, headers: HeaderMap, body: Bytes) -> Response {
    if !origin_ok(&s, &headers) {
        return (StatusCode::FORBIDDEN, "Origin not allowed").into_response();
    }
    // Who asks was found out like for every request: a token, or the session of the app's own
    // tool tester. Without either, clients learn where to get a token before anything is parsed.
    let caller = match known {
        Some(Extension(caller)) => caller,
        None => {
            let mut r = (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "invalid_token", "error_description": "Send Authorization: Bearer <token>. Get one in Invariant under Settings, Access, or through OAuth."})),
            )
                .into_response();
            if let Ok(v) = HeaderValue::from_str(&format!("Bearer resource_metadata=\"{}\", scope=\"read query\"", s.resource_metadata_url())) {
                r.headers_mut().insert(header::WWW_AUTHENTICATE, v);
            }
            return r;
        }
    };
    respond(&s, &caller, &headers, &body).await
}

/// Lets the SDK answer one request of somebody who is known.
async fn respond(s: &AppState, caller: &Caller, headers: &HeaderMap, body: &[u8]) -> Response {
    let mut request = axum::http::Request::post("/mcp").body(axum::body::Body::from(Bytes::copy_from_slice(body))).unwrap_or_default();
    *request.headers_mut() = headers.clone();
    // What the SDK insists on, and clients of this server never had to say.
    let headers = request.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(header::ACCEPT, HeaderValue::from_static("application/json, text/event-stream"));
    headers.entry(header::HOST).or_insert_with(|| HeaderValue::from_static("localhost"));
    request.extensions_mut().insert(caller.clone());
    let server = Server(s.clone());
    // Whose host names and origins are accepted is checked before, see `origin_ok`.
    let config = StreamableHttpServerConfig::default().with_legacy_session_mode(false).with_json_response(true).disable_allowed_hosts();
    let service = StreamableHttpService::new(move || Ok(server.clone()), Arc::new(NeverSessionManager::default()), config);
    let (mut parts, body) = service.handle(request).await.into_parts();
    let Ok(body) = axum::body::to_bytes(axum::body::Body::new(body), usize::MAX).await else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
    // A client of 2026-07-28 is told of a missing right in the header too, so that it can ask.
    if let Ok(reply) = serde_json::from_slice::<Value>(&body)
        && reply["result"]["resultType"].is_string()
        && let Some(challenge) = reply.pointer("/result/_meta/mcp~1www_authenticate/0").and_then(Value::as_str).and_then(|v| HeaderValue::from_str(v).ok())
    {
        parts.status = StatusCode::FORBIDDEN;
        parts.headers.insert(header::WWW_AUTHENTICATE, challenge);
    }
    Response::from_parts(parts, axum::body::Body::from(body))
}

fn server_config(s: &AppState) -> ServerConfig {
    let info = serde_json::from_value(server_info(s)).unwrap_or_default();
    ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_resources().enable_skills().build()).with_server_info(info).with_instructions(INSTRUCTIONS)
}

fn server_info(s: &AppState) -> Value {
    json!({"name": "invariant", "title": "Invariant context layer", "version": env!("CARGO_PKG_VERSION"),
        "icons": [{"src": format!("{}/favicon.png", s.public_url), "mimeType": "image/png", "sizes": ["64x64"]}]})
}

const INSTRUCTIONS: &str = "Use search to find published knowledge, several terms in one call, describe for definitions and schemas, and resolve for values in context. Check the measure, filters, time period and grouping before running a query. Use query for SQL or SPARQL, including SPARQL_TABLE in SQL and SQL_TABLE in SPARQL. Use published METRIC(name) calculations when available. Export returns a selected subgraph. The skill at skill://ask-invariant/SKILL.md says how to work with this server; read it before answering questions about data. Only tools allowed by your token are listed.";

#[derive(Clone)]
struct Server(AppState);

/// Who sent the request, as `post` found out.
fn caller_of(context: &RequestContext<RoleServer>) -> Result<Caller, ErrorData> {
    context.extensions.get::<axum::http::request::Parts>().and_then(|p| p.extensions.get::<Caller>()).cloned().ok_or_else(|| ErrorData::internal_error("nobody is asking", None))
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        server_config(&self.0)
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(&VERSIONS)
    }

    async fn discover(&self, _context: RequestContext<RoleServer>) -> Result<DiscoverResult, ErrorData> {
        // The tools depend on the token.
        Ok(DiscoverResult::from_server_info(VERSIONS.to_vec(), server_config(&self.0)).with_ttl_ms(FRESH_MS).with_cache_scope(CacheScope::Private))
    }

    async fn list_tools(&self, _request: Option<PaginatedRequestParams>, context: RequestContext<RoleServer>) -> Result<ListToolsResult, ErrorData> {
        let listed = listed(&caller_of(&context)?)?;
        Ok(ListToolsResult::with_all_items(listed).with_ttl_ms(FRESH_MS).with_cache_scope(CacheScope::Private))
    }

    async fn list_resources(&self, _request: Option<PaginatedRequestParams>, _context: RequestContext<RoleServer>) -> Result<ListResourcesResult, ErrorData> {
        fresh(json!({"resources": [skills::resource()]}))
    }

    async fn read_resource(&self, request: ReadResourceRequestParams, _context: RequestContext<RoleServer>) -> Result<ReadResourceResponse, ErrorData> {
        Ok(fresh::<ReadResourceResult>(skills::read(&request.uri)?)?.into())
    }

    async fn list_skills(&self, _request: Option<PaginatedRequestParams>, _context: RequestContext<RoleServer>) -> Result<ListSkillsResult, ErrorData> {
        fresh(skills::list())
    }

    async fn get_skill(&self, request: GetSkillRequestParams, _context: RequestContext<RoleServer>) -> Result<GetSkillResult, ErrorData> {
        fresh(skills::get(&request.uri)?)
    }

    async fn call_tool(&self, request: CallToolRequestParams, context: RequestContext<RoleServer>) -> Result<CallToolResponse, ErrorData> {
        let caller = caller_of(&context)?;
        let args = request.arguments.map_or_else(|| json!({}), Value::Object);
        Ok(run_tool(&self.0, &caller, &request.name, args).await?.into())
    }
}

/// A reply of the resource and skill methods, with how long it may be kept.
fn fresh<T: serde::de::DeserializeOwned>(mut reply: Value) -> Result<T, ErrorData> {
    reply["resultType"] = json!("complete");
    reply["ttlMs"] = json!(FRESH_MS);
    reply["cacheScope"] = json!("private");
    serde_json::from_value(reply).map_err(|e| ErrorData::internal_error(e.to_string(), None))
}

fn listed(c: &Caller) -> Result<Vec<rmcp::model::Tool>, ErrorData> {
    tools(c).into_iter().map(|t| serde_json::from_value(t).map_err(|e| ErrorData::internal_error(e.to_string(), None))).collect()
}

async fn run_tool(s: &AppState, c: &Caller, name: &str, args: Value) -> Result<CallToolResult, ErrorData> {
    if let Some(hint) = tools::unknown(name) {
        return Err(ErrorData::invalid_params(format!("unknown tool {name}, {hint}"), None));
    }
    let out = call(s, c, name, args).await;
    s.app.log("mcp", format!("{} called {name}{}", c.0.name, if out.is_err() { " (error)" } else { "" }));
    let result = match out {
        Ok(v) => {
            let mut text = serde_json::to_string(&v).unwrap_or_default();
            if text.len() > MAX_TEXT {
                text.truncate(text.floor_char_boundary(MAX_TEXT));
                text.push_str("\n… The text ends here. structuredContent has the whole answer; a smaller max_rows or limit makes it shorter.");
            }
            json!({"content": [{"type": "text", "text": text}], "structuredContent": v, "isError": false})
        }
        Err(e) => {
            let mut error = json!({"content": [{"type": "text", "text": format!("{e:#}")}], "isError": true});
            if let Some(required) = e.downcast_ref::<tools::ScopeRequired>() {
                let challenge = format!("Bearer resource_metadata=\"{}\", error=\"insufficient_scope\", scope=\"{}\"", s.resource_metadata_url(), required.0.as_str());
                error["_meta"] = json!({"mcp/www_authenticate": [challenge]});
            }
            error
        }
    };
    let mut result: CallToolResult = serde_json::from_value(result).map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
    result.result_type = Some(rmcp::model::ResultType::COMPLETE);
    Ok(result)
}
