//! The study view that MCP Apps hosts, such as Claude, show beside due cards, the study summary
//! and the deck list. Hosts without MCP Apps ignore the `_meta.ui` fields and read the JSON.

use rmcp::model::{MetaObject, ReadResourceResult, Resource, ResourceContents};
use serde_json::json;

pub const URI: &str = "ui://liquidsrs/study.html";
pub const MIME_TYPE: &str = "text/html;profile=mcp-app";
pub const EXTENSION: &str = "io.modelcontextprotocol/ui";

const HTML: &str = include_str!("study.html");

/// Links a tool to the study view.
pub fn tool_meta() -> MetaObject {
    meta(json!({ "ui": { "resourceUri": URI } }))
}

pub fn resource() -> Resource {
    Resource::new(URI, "study")
        .with_title("LiquidSRS study")
        .with_description("Flashcards to review due cards, a progress summary and the deck list.")
        .with_mime_type(MIME_TYPE)
}

/// The view loads nothing from the network and talks only to its host.
pub fn contents() -> ReadResourceResult {
    ReadResourceResult::new(vec![
        ResourceContents::text(HTML, URI)
            .with_mime_type(MIME_TYPE)
            .with_meta(meta(json!({ "ui": { "prefersBorder": false } }))),
    ])
}

fn meta(value: serde_json::Value) -> MetaObject {
    match value {
        serde_json::Value::Object(object) => object.into(),
        _ => MetaObject::default(),
    }
}
