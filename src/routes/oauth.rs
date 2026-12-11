use laravel::http::middleware::Throttle;
use laravel::prelude::*;

use crate::http::handlers::{agent_discovery, oauth_authorizations, oauth_clients, oauth_tokens};

/// Where assistants register and get tokens. They call these from their own servers or apps, so
/// the routes run outside the `web` group, and each handler scopes its own database access.
pub fn routes(route: &mut Router) {
    route
        .post("/oauth/register", oauth_clients::store)
        .middleware(Throttle::per_minute(10).bucket("oauth-register"));
    route
        .post("/oauth/token", oauth_tokens::store)
        .middleware(Throttle::per_minute(60).bucket("oauth-token"));
}

/// The server's metadata, and the page a learner approves an assistant on, in the `web` group.
pub fn approval_routes(route: &mut Router) {
    route.get(
        "/.well-known/oauth-authorization-server",
        agent_discovery::authorization_server,
    );
    route.get("/oauth/authorize", oauth_authorizations::create);
    route
        .post("/oauth/authorize", oauth_authorizations::store)
        .middleware(Throttle::per_minute(10).bucket("oauth-approval"));
}
