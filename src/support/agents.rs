//! What AI agents read: Markdown responses, and the description of the MCP server that
//! `/llms.txt` serves.

use laravel::http::header;
use laravel::prelude::*;

/// The MCP address to give assistants. It always answers as the current version.
pub const MCP_PATH: &str = "/mcp";
/// Version 1 of the MCP server, kept for assistants set up with it.
pub const MCP_V1_PATH: &str = "/mcp/v1";
pub(crate) const PROTECTED_RESOURCE: &str = "/.well-known/oauth-protected-resource";

pub fn base_url() -> String {
    laravel::config().app.url.trim_end_matches('/').to_owned()
}

/// Whether the client asked for Markdown ahead of HTML, as agents do with `Accept: text/markdown`.
pub fn wants_markdown(request: &Request) -> bool {
    request.prefers(&["text/html", "text/markdown"]) == Some("text/markdown")
}

pub fn markdown(body: String) -> Response {
    let tokens = (body.len() / 4).to_string();

    (
        [
            (header::CONTENT_TYPE, "text/markdown; charset=utf-8".to_owned()),
            (header::VARY, "Accept".to_owned()),
            (header::HeaderName::from_static("x-markdown-tokens"), tokens),
        ],
        body,
    )
        .into_response()
}

pub fn about() -> String {
    let base = base_url();

    format!(
        "# LiquidSRS

> Spaced repetition for any subject, scheduled with FSRS. Learners create and review flashcards from \
inside the AI assistant they already use, through MCP.

## For AI agents

- [MCP server]({base}{MCP_PATH}): streamable HTTP, always the current version. Send a personal access token as a bearer token.
- [MCP server card]({base}/.well-known/mcp/server-card.json): the server's tools and how to authenticate.
- [Agent skills]({base}/.well-known/agent-skills/index.json): a Socratic tutor skill that saves progress \
with the `tutor_state` tool, and a deck review skill. The server also offers both as MCP prompts.
- Tools: `create_cards`, `list_decks`, `get_due_cards`, `record_reviews`, `search_cards`, \
`send_feedback`, `study_summary`, `get_topics`, `tutor_state`, `review_decks`, `revise_decks`, `revise_topics`. Assistants that support MCP Apps show due cards, the \
study summary, the deck list and tutor skill maps in an interactive view.
"
    )
}
