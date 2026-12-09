use laravel::http::middleware::Throttle;
use laravel::prelude::*;

use crate::http::handlers::mcp;
use crate::support::agents;

/// Version 1 of the MCP server. Within a version, tools only gain optional arguments and output
/// fields. `/mcp` answers as the current version, for clients set up before versions existed.
///
/// Assistants call this with a bearer token, so it runs outside the `web` group: no session and
/// no CSRF check. The handler scopes its own database access, because tool calls run on their own task.
pub fn routes(route: &mut Router) {
    route
        .middleware(Throttle::per_minute(120).bucket("mcp"))
        .group(|route| {
            route.post(agents::MCP_PATH, mcp::store);
            route.post("/mcp", mcp::store);
        });
}
