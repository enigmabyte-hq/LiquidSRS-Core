use laravel::http::middleware::Throttle;
use laravel::prelude::*;

use crate::http::handlers::{oauth_clients, oauth_tokens};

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
