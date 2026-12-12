use laravel::http::middleware::{LimitBody, Throttle};
use laravel::prelude::*;
use serde_json::json;

use crate::http::handlers::archives;
use crate::http::middleware::require_learners_own_token;
use crate::support::agents;

/// Served under `/api/v1`. A change that would break a client of this version goes into a new
/// version beside it.
pub fn routes(route: &mut Router) {
    route.get("/version", async || {
        Json(json!({
            "api": "v1",
            "app": env!("CARGO_PKG_VERSION"),
            "mcp": agents::MCP_PATH,
            "archive": ARCHIVE_PATH,
        }))
    });

    route
        .middleware(Throttle::per_minute(10).bucket("archive"))
        .middleware(require_learners_own_token)
        .group(|route| {
            route.get("/archive", archives::show);
            route
                .post("/archive", archives::store)
                .middleware(LimitBody::megabytes(64));
        });
}

/// Where another server reads and sends a learner's archive.
pub const ARCHIVE_PATH: &str = "/api/v1/archive";
