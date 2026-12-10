//! A Model Context Protocol server over streamable HTTP, built on the official `rmcp` SDK.

mod study_app;
mod tools;

use std::sync::Arc;

use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

use crate::models::User;
use tools::Server;

/// The service that answers one learner's request. Each request stands alone and gets a plain JSON
/// answer, so no session outlives it.
pub fn service(user: User) -> laravel::Result<StreamableHttpService<Server, LocalSessionManager>> {
    // The Host allowlist guards unauthenticated servers on localhost against DNS rebinding.
    // Every request here already carries a bearer token.
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_sse_keep_alive(None)
        .disable_allowed_hosts();

    let server = Server::new(user)?;

    Ok(StreamableHttpService::new(
        move || Ok(server.clone()),
        Arc::new(LocalSessionManager::default()),
        config,
    ))
}
