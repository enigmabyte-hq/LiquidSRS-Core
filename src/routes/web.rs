use laravel::prelude::*;

use crate::http::handlers::agent_discovery;

/// What AI agents look for at well-known addresses, and with the `oauth` feature the page a
/// learner approves one on. An application built on this one adds its own pages to the `web`
/// group beside these.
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
        "/.well-known/agent-skills/liquidsrs-deck-review/SKILL.md",
        agent_discovery::deck_review_skill,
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
        "/.well-known/oauth-protected-resource/mcp/v1",
        agent_discovery::protected_resource,
    );

    #[cfg(feature = "oauth")]
    crate::routes::oauth::approval_routes(route);

    route.fallback(async || laravel::abort(404));
}
