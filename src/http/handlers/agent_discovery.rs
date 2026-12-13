//! The files AI agents and crawlers look for at well-known addresses.

use laravel::http::header;
use laravel::prelude::*;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::support::agents::{self, MCP_PATH, PROTECTED_RESOURCE, base_url};

const TUTOR_SKILL: &str = include_str!("../../../skills/liquidsrs-tutor/SKILL.md");

const TOOLS: [&str; 8] = [
    "create_cards",
    "list_decks",
    "get_due_cards",
    "record_reviews",
    "search_cards",
    "send_feedback",
    // TODO: "add_public_deck", off in core for now.
    "study_summary",
    "tutor_state",
];

fn text(content_type: &'static str, body: String) -> Response {
    ([(header::CONTENT_TYPE, content_type)], body).into_response()
}

pub async fn llms() -> Response {
    agents::markdown(agents::about())
}

pub async fn server_card() -> Response {
    let base = base_url();

    Json(json!({
        "$schema": "https://static.modelcontextprotocol.io/schemas/mcp-server-card/v1.json",
        "version": "1.0",
        "serverInfo": { "name": "liquidsrs", "title": "LiquidSRS", "version": env!("CARGO_PKG_VERSION") },
        "description": "Create, review and schedule spaced-repetition flashcards, and save tutoring progress.",
        "documentationUrl": format!("{base}/llms.txt"),
        "transport": { "type": "streamable-http", "endpoint": format!("{base}{MCP_PATH}") },
        "authentication": {
            "required": true,
            "schemes": ["bearer"],
            "description": "A personal access token.",
        },
        "capabilities": { "tools": { "listChanged": false } },
        "tools": TOOLS.iter().map(|name| json!({ "name": name })).collect::<Vec<_>>(),
    }))
    .into_response()
}

pub async fn skills() -> Response {
    let base = base_url();
    let digest = hex::encode(Sha256::digest(TUTOR_SKILL.as_bytes()));

    Json(json!({
        "$schema": "https://schemas.agentskills.io/discovery/0.2.0/schema.json",
        "skills": [{
            "name": "liquidsrs-tutor",
            "type": "skill-md",
            "description": "Socratic tutoring to mastery that saves its skill map in LiquidSRS and turns what the learner learns into flashcards.",
            "url": format!("{base}/.well-known/agent-skills/liquidsrs-tutor/SKILL.md"),
            "digest": format!("sha256:{digest}"),
        }],
    }))
    .into_response()
}

pub async fn tutor_skill() -> Response {
    text("text/markdown; charset=utf-8", TUTOR_SKILL.to_owned())
}

pub async fn api_catalog() -> Response {
    let base = base_url();
    let catalog = json!({
        "linkset": [{
            "anchor": format!("{base}{MCP_PATH}"),
            "service-desc": [{ "href": format!("{base}/.well-known/mcp/server-card.json"), "type": "application/json" }],
            "service-doc": [{ "href": format!("{base}/llms.txt"), "type": "text/markdown" }],
        }],
    });

    text("application/linkset+json", catalog.to_string())
}

/// Assistants send a token made with `tokens:create`, or with the `oauth` feature sign in with
/// this server's own OAuth. The resource is the MCP address the metadata's own address names,
/// because clients check it against the address they dialed.
pub async fn protected_resource(request: Request) -> Response {
    let base = base_url();
    let path = match request.path().strip_prefix(PROTECTED_RESOURCE) {
        Some("") | None => MCP_PATH,
        Some(path) => path,
    };
    let mut resource = serde_json::Map::new();
    resource.insert("resource".into(), json!(format!("{base}{path}")));
    resource.insert("resource_name".into(), json!("LiquidSRS"));
    if cfg!(feature = "oauth") {
        resource.insert("authorization_servers".into(), json!([base]));
    }
    resource.insert("bearer_methods_supported".into(), json!(["header"]));
    resource.insert("resource_documentation".into(), json!(format!("{base}/llms.txt")));

    Json(resource).into_response()
}

#[cfg(feature = "oauth")]
/// OAuth authorization server metadata (RFC 8414), as MCP clients look for it.
pub async fn authorization_server() -> Response {
    let base = base_url();

    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/oauth/authorize"),
        "token_endpoint": format!("{base}/oauth/token"),
        "registration_endpoint": format!("{base}/oauth/register"),
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "authorization_response_iss_parameter_supported": true,
    }))
    .into_response()
}
