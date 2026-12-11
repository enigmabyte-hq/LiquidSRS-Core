use laravel::http::middleware::Throttle;
use laravel::prelude::*;

use crate::http::handlers::{agent_discovery, oauth_authorizations};

/// What AI agents look for at well-known addresses, and the page a learner approves one on. An application built on this one adds its
/// own pages to the `web` group beside these.
pub fn routes(route: &mut Router) {
    route.get("/llms.txt", agent_discovery::llms);
    route.get("/.well-known/api-catalog", agent_discovery::api_catalog);
    route.get("/.well-known/mcp/server-card.json", agent_discovery::server_card);
    route.get("/.well-known/agent-skills/index.json", agent_discovery::skills);
    route.get(
        "/.well-known/agent-skills/liquidsrs-tutor/SKILL.md",
        agent_discovery::tutor_skill,
    );
    route.get(
        "/.well-known/oauth-protected-resource",
        agent_discovery::protected_resource,
    );
    route.get(
        "/.well-known/oauth-protected-resource/mcp",
        agent_discovery::protected_resource,
    );

    route.get(
        "/.well-known/oauth-authorization-server",
        agent_discovery::authorization_server,
    );
    route.get("/oauth/authorize", oauth_authorizations::create);
    route
        .post("/oauth/authorize", oauth_authorizations::store)
        .middleware(Throttle::per_minute(10).bucket("oauth-approval"));

    route.fallback(async || laravel::abort(404));
}
