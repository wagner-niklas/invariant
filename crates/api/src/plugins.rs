//! Per-installation plugin archives. The only server configuration that leaves Invariant
//! in a download is its public origin. Users sign in through the existing OAuth flow.
use crate::auth::Scope;
use crate::openapi::get;
use crate::state::{ApiError, ApiResult, AppState, Caller};
use anyhow::{Result, ensure};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::IntoResponse;
use invariant_engine::app::App;
use parking_lot::RwLock;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

const SKILL: &str = include_str!("../../../plugins/invariant/skills/ask-invariant/SKILL.md");
const LOGO: &[u8] = include_bytes!("../../../apps/web/public/favicon.png");
const SETTINGS: &str = "plugin-links.json";

pub fn routes() -> crate::openapi::Api {
    crate::openapi::Api::new().route("/api/plugins", get(list)).route("/api/plugins/{provider}", get(download).put(save_link)).route("/docs/mcp", get(async || include_str!("../../../docs/mcp.md")))
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Provider {
    Chatgpt,
    Claude,
}

#[derive(schemars::JsonSchema, Clone, Default, Deserialize, Serialize)]
pub struct Links {
    origin: String,
    chatgpt: Option<String>,
    claude: Option<String>,
}

impl Links {
    fn persist(&self, app: &App) -> Result<()> {
        app.ks.state.write(SETTINGS, self)
    }

    pub fn load(app: &App, origin: &str) -> Result<Arc<RwLock<Self>>> {
        let mut links = Self { origin: origin.to_owned(), ..Default::default() };
        if let Some(saved) = app.ks.state.read::<Option<Self>>(SETTINGS)? {
            // A moved installation needs fresh packages with the new OAuth endpoints.
            if saved.origin == origin {
                links.chatgpt = checked_link(Provider::Chatgpt, saved.chatgpt)?;
                links.claude = checked_link(Provider::Claude, saved.claude)?;
            }
        }
        Ok(Arc::new(RwLock::new(links)))
    }
}

fn checked_link(provider: Provider, value: Option<String>) -> Result<Option<String>> {
    let Some(value) = value.filter(|v| !v.trim().is_empty()) else { return Ok(None) };
    let url = Url::parse(value.trim())?;
    let host = match provider {
        Provider::Chatgpt => "chatgpt.com",
        Provider::Claude => "claude.ai",
    };
    ensure!(
        url.scheme() == "https" && url.host_str() == Some(host) && url.port().is_none() && url.username().is_empty() && url.password().is_none() && url.path() != "/",
        "Use the HTTPS share link copied from the plugin in {host}"
    );
    Ok(Some(url.to_string()))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct ShareLink {
    url: String,
}

async fn save_link(State(s): State<AppState>, caller: Caller, Path(provider): Path<Provider>, Json(input): Json<ShareLink>) -> ApiResult<Json<Links>> {
    caller.require(Scope::Admin)?;
    let link = checked_link(provider, Some(input.url))?;
    let mut current = s.plugins.write();
    let mut next = current.clone();
    match provider {
        Provider::Chatgpt => next.chatgpt = link,
        Provider::Claude => next.claude = link,
    }
    next.persist(&s.app)?;
    *current = next.clone();
    Ok(Json(next))
}

fn public_origin(base: &str) -> Result<Url> {
    let url = Url::parse(base)?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none(),
        "Configure the Invariant public URL as a server origin without credentials, path, query or fragment"
    );
    Ok(url)
}

fn cloud_candidate(url: &Url) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    let host = url.host_str().unwrap_or("").trim_matches(['[', ']']).trim_end_matches('.');
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => !ip.is_private() && !ip.is_loopback() && !ip.is_unspecified() && !ip.is_link_local(),
        Ok(std::net::IpAddr::V6(ip)) => !ip.is_loopback() && !ip.is_unspecified() && !ip.is_unique_local() && !ip.is_unicast_link_local(),
        Err(_) => host.contains('.') && !host.ends_with(".localhost") && !host.ends_with(".local"),
    }
}

async fn list(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let url = public_origin(&s.public_url);
    let links = s.plugins.read();
    Ok(Json(json!({
        "chatgpt": links.chatgpt, "claude": links.claude,
        "valid_origin": url.is_ok(), "cloud_candidate": url.as_ref().is_ok_and(cloud_candidate),
        "version": env!("CARGO_PKG_VERSION"), "skill": SKILL,
    })))
}

async fn download(State(s): State<AppState>, c: Caller, Path(provider): Path<Provider>) -> ApiResult<axum::response::Response> {
    c.require(Scope::Read)?;
    let file = match provider {
        Provider::Chatgpt => "attachment; filename=\"invariant-chatgpt.zip\"",
        Provider::Claude => "attachment; filename=\"invariant-claude.zip\"",
    };
    let bytes = package(provider, &s.public_url).map_err(|e| ApiError::bad(e.to_string()))?;
    Ok(([(header::CONTENT_TYPE, "application/zip"), (header::CONTENT_DISPOSITION, file), (header::CACHE_CONTROL, "private, no-store")], bytes).into_response())
}

fn package(provider: Provider, base: &str) -> Result<Vec<u8>> {
    let origin = public_origin(base)?.origin().ascii_serialization();
    let endpoint = format!("{origin}/mcp");
    let mut manifest = json!({
        "name": "invariant", "version": env!("CARGO_PKG_VERSION"), "author": {"name": "Invariant"},
        "description": "Answer business questions with published definitions, reviewed metrics and live data from Invariant."
    });
    let (manifest_path, mcp_path, server) = match provider {
        Provider::Chatgpt => {
            manifest["$schema"] = json!("https://agent-plugins.org/schemas/1.0.0/plugin.schema.json");
            manifest["extensions"] = json!({"com.openai": {"interface": {
                "displayName": "Invariant", "developerName": "Invariant", "category": "Data & Analytics",
                "shortDescription": "Ask about your business data",
                "longDescription": manifest["description"], "brandColor": "#34557F",
                "logo": "./assets/invariant.png", "composerIcon": "./assets/invariant.png",
                "defaultPrompt": ["What data is available in Invariant?", "Which metrics have been reviewed?"]
            }}});
            (
                "plugin.json",
                "mcp.json",
                json!({
                    "$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
                    "mcpServers": {"invariant": {"type": "streamable-http", "url": endpoint,
                        "extensions": {"com.openai": {"auth": {
                            "type": "oauth", "client": {"mode": "dcr"}, "defaultScopes": ["read", "query"],
                            "authorizationUrl": format!("{origin}/oauth/authorize"),
                            "tokenUrl": format!("{origin}/oauth/token"),
                            "registrationUrl": format!("{origin}/oauth/register")
                        }}}
                    }}
                }),
            )
        }
        Provider::Claude => {
            manifest["icon"] = json!("./assets/invariant.png");
            (
                ".claude-plugin/plugin.json",
                ".mcp.json",
                json!({
                    "mcpServers": {"invariant": {"type": "http", "url": endpoint}}
                }),
            )
        }
    };
    invariant_semantic::export::zip(&[
        (manifest_path.into(), serde_json::to_vec_pretty(&manifest)?),
        (mcp_path.into(), serde_json::to_vec_pretty(&server)?),
        ("skills/ask-invariant/SKILL.md".into(), SKILL.as_bytes().to_vec()),
        ("assets/invariant.png".into(), LOGO.to_vec()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn both_archives_are_self_contained_and_use_the_configured_origin() {
        for (provider, manifest_path, mcp_path) in [(Provider::Chatgpt, "plugin.json", "mcp.json"), (Provider::Claude, ".claude-plugin/plugin.json", ".mcp.json")] {
            let bytes = package(provider, "https://data.example.com:8443").unwrap();
            let files: BTreeMap<_, _> = invariant_semantic::export::unzip(&bytes).unwrap().into_iter().collect();
            assert_eq!(files.len(), 4);
            let manifest: Value = serde_json::from_slice(&files[manifest_path]).unwrap();
            let config: Value = serde_json::from_slice(&files[mcp_path]).unwrap();
            let mcp = &config["mcpServers"]["invariant"];
            assert_eq!(mcp["url"], "https://data.example.com:8443/mcp");
            assert!(mcp.get("headers").is_none());
            assert_eq!(manifest["name"], "invariant");
            let logo = match provider {
                Provider::Chatgpt => {
                    assert_eq!(mcp["type"], "streamable-http");
                    let auth = &mcp["extensions"]["com.openai"]["auth"];
                    assert_eq!(auth["client"]["mode"], "dcr");
                    assert_eq!(auth["registrationUrl"], "https://data.example.com:8443/oauth/register");
                    assert_eq!(auth["defaultScopes"], json!(["read", "query"]));
                    let ui = &manifest["extensions"]["com.openai"]["interface"];
                    assert!(ui["shortDescription"].as_str().unwrap().chars().count() <= 30);
                    assert_eq!(ui["logo"], ui["composerIcon"]);
                    &ui["logo"]
                }
                Provider::Claude => {
                    assert_eq!(mcp["type"], "http");
                    &manifest["icon"]
                }
            };
            let path = logo.as_str().unwrap().strip_prefix("./").unwrap();
            let png = &files[path];
            assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
            assert_eq!(&png[16..20], &png[20..24]);
            assert!(u32::from_be_bytes(png[16..20].try_into().unwrap()) >= 48);
            let skill = std::str::from_utf8(&files["skills/ask-invariant/SKILL.md"]).unwrap();
            let header: Value = serde_yaml::from_str(skill.strip_prefix("---\n").unwrap().split_once("\n---\n").unwrap().0).unwrap();
            assert_eq!(header["name"], "ask-invariant");
            assert!(!header["description"].as_str().unwrap().is_empty());
            assert!(!skill.contains("`ask`"));
            for tool in ["search", "describe", "resolve", "query", "explain", "export"] {
                assert!(skill.contains(&format!("`{tool}`")), "missing {tool}");
            }
        }
    }

    #[test]
    fn links_are_provider_specific_and_downloads_cannot_package_credentials() {
        for bad in ["https://chatgpt.com.evil.test/plugins/x", "javascript:alert(1)", "https://user@chatgpt.com/plugins/x", "https://claude.ai/plugin/x"] {
            assert!(checked_link(Provider::Chatgpt, Some(bad.into())).is_err());
        }
        assert!(checked_link(Provider::Claude, Some("https://claude.ai/customize/plugins/demo".into())).is_ok());
        assert!(checked_link(Provider::Claude, Some(String::new())).unwrap().is_none());
        for bad in ["https://user:pass@data.test", "https://data.test/?token=foo", "https://data.test/#token=foo"] {
            assert!(package(Provider::Claude, bad).is_err());
        }
        for local in ["http://localhost:8080", "https://127.0.0.1", "https://[::1]", "https://192.168.1.1"] {
            assert!(!cloud_candidate(&public_origin(local).unwrap()));
        }
        assert!(cloud_candidate(&public_origin("https://data.example.com").unwrap()));
    }
}
