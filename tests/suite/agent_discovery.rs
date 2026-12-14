use laravel::testing::prelude::*;
use serde_json::json;

#[laravel::test]
async fn agents_read_llms_txt(app: Application) {
    app.get("/llms.txt")
        .await
        .assert_ok()
        .assert_header("content-type", "text/markdown; charset=utf-8")
        .assert_see("# LiquidSRS")
        .assert_see("/mcp)")
        .assert_dont_see("/mcp/v1)");
}

#[laravel::test]
async fn agents_can_discover_the_mcp_server_and_the_tutor_skill(app: Application) {
    let card = app.get("/.well-known/mcp/server-card.json").await;
    card.assert_ok();
    assert_eq!(card.json()["transport"]["type"], "streamable-http");
    assert!(card.json()["transport"]["endpoint"].as_str().unwrap().ends_with("/mcp"));

    let version = app.get("/api/v1/version").await;
    version.assert_ok();
    assert_eq!(version.json()["mcp"], "/mcp");
    assert_eq!(card.json()["tools"].as_array().unwrap().len(), 11);

    let skills = app.get("/.well-known/agent-skills/index.json").await;
    skills.assert_ok();
    assert_eq!(skills.json()["skills"][0]["name"], "liquidsrs-tutor");
    assert_eq!(skills.json()["skills"][1]["name"], "liquidsrs-deck-review");
    app.get("/.well-known/agent-skills/liquidsrs-deck-review/SKILL.md")
        .await
        .assert_ok()
        .assert_see("revise_decks")
        .assert_see("delete_deck");

    app.get("/.well-known/agent-skills/liquidsrs-tutor/SKILL.md")
        .await
        .assert_ok()
        .assert_see("Jane Street");
    app.get("/.well-known/api-catalog")
        .await
        .assert_ok()
        .assert_header("content-type", "application/linkset+json");
    app.get("/.well-known/oauth-protected-resource").await.assert_ok();
}

#[laravel::test]
async fn unknown_urls_are_not_found(app: Application) {
    app.get("/no-such-page").await.assert_not_found();
    app.post("/no-such-page").await.assert_not_found();
    app.get("/api/v1/no-such-route")
        .await
        .assert_not_found()
        .assert_json(json!({ "message": "Not Found" }));
}

#[laravel::test]
async fn responses_carry_security_headers(app: Application) {
    app.get("/")
        .await
        .assert_header("x-frame-options", "SAMEORIGIN")
        .assert_header("x-content-type-options", "nosniff")
        .assert_header("cross-origin-opener-policy", "same-origin")
        .assert_header("cross-origin-resource-policy", "same-origin")
        .assert_header_present("referrer-policy")
        .assert_header_present("permissions-policy")
        .assert_header_missing("strict-transport-security");

    app.get("/llms.txt").await.assert_header(
        "content-security-policy",
        "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
    );
}

#[laravel::test]
async fn every_link_for_agents_starts_at_the_configured_address(app: Application) {
    let base = laravel::config().app.url.trim_end_matches('/').to_owned();
    let mcp = format!("{base}/mcp");

    let llms = app.get("/llms.txt").await;
    let body = llms.text();
    assert!(body.contains(&format!("]({mcp})")), "{body}");
    llms.assert_header("vary", "Accept")
        .assert_header("x-markdown-tokens", &(body.len() / 4).to_string());

    let card = app.get("/.well-known/mcp/server-card.json").await;
    assert_eq!(card.json()["transport"]["endpoint"], mcp);

    let resource = app.get("/.well-known/oauth-protected-resource/mcp").await;
    resource.assert_ok();
    assert_eq!(resource.json()["resource"], mcp);
    assert_eq!(resource.json()["bearer_methods_supported"], json!(["header"]));
    assert_eq!(resource.json()["resource_documentation"], format!("{base}/llms.txt"));
}

#[laravel::test]
async fn any_site_may_call_the_api_without_credentials(app: Application) {
    app.request(laravel::http::Method::OPTIONS, "/api/v1/version")
        .header("origin", "https://assistant.example")
        .header("access-control-request-method", "GET")
        .await
        .assert_header("access-control-allow-origin", "*")
        .assert_header("access-control-max-age", "0");

    app.get("/api/v1/version")
        .header("origin", "https://assistant.example")
        .await
        .assert_ok()
        .assert_header("access-control-allow-origin", "*")
        .assert_header_missing("access-control-allow-credentials");

    app.get("/llms.txt")
        .header("origin", "https://assistant.example")
        .await
        .assert_header_missing("access-control-allow-origin");
}

/// A page an application adds on top of the core, answering agents in Markdown.
async fn page(request: laravel::prelude::Request) -> laravel::prelude::Response {
    if app::support::agents::wants_markdown(&request) {
        app::support::agents::markdown("# Page".to_owned())
    } else {
        laravel::prelude::IntoResponse::into_response("<h1>Page</h1>")
    }
}

fn app_with_a_page() -> Application {
    app::testing::configure()
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/page", page);
            });
        })
        .create()
}

#[laravel::test(app = app_with_a_page)]
async fn agents_that_ask_for_markdown_get_it(app: Application) {
    let cases = [
        ("text/markdown", true),
        ("text/html;q=0.5, text/markdown", true),
        ("text/markdown;q=0.4, text/html", false),
        ("text/html", false),
        ("application/json", false),
    ];

    for (accept, markdown) in cases {
        let response = app.get("/page").header("accept", accept).await;

        response.assert_ok();
        assert_eq!(response.text().starts_with("# Page"), markdown, "Accept: {accept}");
    }
}

/// The OAuth server is there only with the `oauth` feature, and the resource names it only then.
#[laravel::test]
async fn the_oauth_server_is_advertised_only_with_its_feature(app: Application) {
    let resource = app.get("/.well-known/oauth-protected-resource").await.json();
    let metadata = app.get("/.well-known/oauth-authorization-server").await;
    let register = app
        .post("/oauth/register")
        .json(json!({ "client_name": "Assistant", "redirect_uris": ["https://assistant.example/back"] }))
        .await;

    if cfg!(feature = "oauth") {
        assert_eq!(
            resource["authorization_servers"],
            json!([app::support::agents::base_url()])
        );
        metadata.assert_ok();
        register.assert_status(201);
    } else {
        assert!(resource.get("authorization_servers").is_none(), "{resource}");
        metadata.assert_not_found();
        register.assert_not_found();
        app.get("/oauth/authorize").await.assert_not_found();
    }
}

/// Each address the MCP server answers at has metadata naming that address, and a request there
/// without a token is pointed at it, so a client that checks the resource against what it dialed
/// accepts it. The metadata at the root names the site, as RFC 9728 builds that address from it.
#[laravel::test]
async fn each_mcp_address_names_itself_as_the_resource(app: Application) {
    let base = laravel::config().app.url.trim_end_matches('/').to_owned();

    for path in ["/mcp", "/mcp/v1"] {
        let metadata = format!("{base}/.well-known/oauth-protected-resource{path}");
        app.post(path)
            .json(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
            .await
            .assert_unauthorized()
            .assert_header(
                "www-authenticate",
                &format!(r#"Bearer realm="LiquidSRS", resource_metadata="{metadata}""#),
            );

        let resource = app.get(&metadata[base.len()..]).await;
        resource.assert_ok();
        assert_eq!(resource.json()["resource"], format!("{base}{path}"), "{path}");
    }

    let root = app.get("/.well-known/oauth-protected-resource").await;
    assert_eq!(root.json()["resource"], base);
}
