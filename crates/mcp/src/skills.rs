//! The skill of this server, offered as the Skills extension of MCP has it
//! (`io.modelcontextprotocol/skills`): `skills/list` and `skills/get` say what there is, and each
//! file is an ordinary resource, so a client that only knows resources can read it too.

use rmcp::ErrorData;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fmt::Write;

pub(crate) const URI: &str = "skill://ask-invariant/SKILL.md";
/// The same file the plugin packages carry.
const SKILL: &str = include_str!("../../../plugins/invariant/skills/ask-invariant/SKILL.md");

/// A field of the frontmatter. It holds one line per field.
fn frontmatter(field: &str) -> &'static str {
    SKILL.lines().skip(1).take_while(|l| *l != "---").find_map(|l| l.strip_prefix(field)?.strip_prefix(':')).map_or("", str::trim)
}

fn entry() -> Value {
    let digest = Sha256::digest(SKILL.as_bytes()).iter().fold(String::from("sha256:"), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    });
    json!({
        "uri": URI,
        "frontmatter": {"name": frontmatter("name"), "description": frontmatter("description")},
        "resources": [{"uri": URI, "digest": digest, "size": SKILL.len()}]
    })
}

/// What `resources/list` shows.
pub(crate) fn resource() -> Value {
    json!({"uri": URI, "name": frontmatter("name"), "description": frontmatter("description"), "mimeType": "text/markdown", "size": SKILL.len()})
}

fn unknown(uri: &str) -> ErrorData {
    ErrorData::invalid_params(format!("No skill is served at {uri}. There is {URI}."), None)
}

/// What `resources/read` answers.
pub(crate) fn read(uri: &str) -> Result<Value, ErrorData> {
    if uri != URI {
        return Err(unknown(uri));
    }
    Ok(json!({"contents": [{"uri": URI, "mimeType": "text/markdown", "text": SKILL}]}))
}

/// What `skills/list` answers.
pub(crate) fn list() -> Value {
    json!({"skills": [entry()]})
}

/// What `skills/get` answers.
pub(crate) fn get(uri: &str) -> Result<Value, ErrorData> {
    if uri != URI {
        return Err(unknown(uri));
    }
    Ok(json!({"skill": entry()}))
}
