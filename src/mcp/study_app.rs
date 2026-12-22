//! The study view that MCP Apps hosts, such as Claude, show beside due cards, the study summary
//! and the deck list. Hosts without MCP Apps ignore the `_meta.ui` fields and read the JSON.

use std::sync::LazyLock;

use rmcp::model::{MetaObject, ReadResourceResult, Resource, ResourceContents};
use serde_json::json;

pub const MIME_TYPE: &str = "text/html;profile=mcp-app";
pub const EXTENSION: &str = "io.modelcontextprotocol/ui";

const HTML: &str = include_str!("study.html");

/// The address names a hash of the page, so a host that keeps views by address fetches the page
/// again once it changes.
static URI: LazyLock<String> = LazyLock::new(|| format!("ui://liquidsrs/study-{:012x}.html", fnv1a(HTML) >> 16));

pub fn uri() -> &'static str {
    &URI
}

/// Whether `uri` is an address the view has had. Each still reads, as the current page, for
/// conversations that show a result from before it changed.
pub fn is_view(uri: &str) -> bool {
    uri == "ui://liquidsrs/study.html"
        || uri
            .strip_prefix("ui://liquidsrs/study-")
            .and_then(|rest| rest.strip_suffix(".html"))
            .is_some_and(|hash| hash.len() == 12 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Links a tool to the study view.
pub fn tool_meta() -> MetaObject {
    meta(json!({ "ui": { "resourceUri": uri() } }))
}

/// Tells the study view that sending the same call again would be refused again. An answer without
/// it, such as one that asks to wait, is worth another try.
pub fn refused_meta() -> MetaObject {
    meta(json!({ "liquidsrs/refused": true }))
}

pub fn resource() -> Resource {
    Resource::new(uri(), "study")
        .with_title("LiquidSRS study")
        .with_description("Flashcards to review due cards, a progress summary and the deck list.")
        .with_mime_type(MIME_TYPE)
}

/// The view loads nothing from the network and talks only to its host.
pub fn contents(uri: &str) -> ReadResourceResult {
    ReadResourceResult::new(vec![
        ResourceContents::text(HTML, uri)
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
