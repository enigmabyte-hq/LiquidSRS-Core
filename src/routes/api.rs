use laravel::prelude::*;
use serde_json::json;

use crate::support::agents;

/// Served under `/api/v1`. A change that would break a client of this version goes into a new
/// version beside it.
pub fn routes(route: &mut Router) {
    route.get("/version", async || {
        Json(json!({
            "api": "v1",
            "app": env!("CARGO_PKG_VERSION"),
            "mcp": agents::MCP_PATH,
        }))
    });
}
