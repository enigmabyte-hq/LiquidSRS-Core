use laravel::testing::prelude::*;
use serde_json::json;

#[laravel::test]
async fn agents_read_llms_txt(app: Application) {
    app.get("/llms.txt")
        .await
        .assert_ok()
        .assert_header("content-type", "text/markdown; charset=utf-8")
        .assert_see("# LiquidSRS")
        .assert_see("/mcp/v1");
}

#[laravel::test]
async fn agents_can_discover_the_mcp_server_and_the_tutor_skill(app: Application) {
    let card = app.get("/.well-known/mcp/server-card.json").await;
    card.assert_ok();
    assert_eq!(card.json()["transport"]["type"], "streamable-http");
    assert!(
        card.json()["transport"]["endpoint"]
            .as_str()
            .unwrap()
            .ends_with("/mcp/v1")
    );

    let version = app.get("/api/v1/version").await;
    version.assert_ok();
    assert_eq!(version.json()["mcp"], "/mcp/v1");
    assert_eq!(card.json()["tools"].as_array().unwrap().len(), 8);

    let skills = app.get("/.well-known/agent-skills/index.json").await;
    skills.assert_ok();
    assert_eq!(skills.json()["skills"][0]["name"], "liquidsrs-tutor");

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

    let page = app.get("/").await;
    let policy = page.header("content-security-policy").unwrap().to_owned();
    assert!(policy.contains("default-src 'self'"));
    assert!(policy.contains("script-src 'self' 'nonce-"));
    assert!(!policy.contains("unsafe-inline"));
    assert!(!policy.contains("unsafe-eval"));
}
