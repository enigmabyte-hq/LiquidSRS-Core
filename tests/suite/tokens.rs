use app::models::{ApiToken, User};
use laravel::testing::prelude::*;

#[laravel::test]
async fn a_token_from_the_command_opens_the_mcp_server(app: Application) -> laravel::Result<()> {
    let result = app.command("tokens:create Ada@Example.com --name Claude").await;
    result
        .assert_successful()
        .assert_error_output_contains("ada@example.com");

    let user = User::first_where(User::email.eq("ada@example.com")).await?.unwrap();
    let token = user.api_tokens().first().await?.unwrap();
    assert_eq!(token.name, "Claude");

    let plain_text = result.output().trim().to_owned();
    assert!(plain_text.starts_with(ApiToken::PREFIX));
    assert_eq!(ApiToken::hash(&plain_text), token.token_hash);

    app.post("/mcp")
        .token(&plain_text)
        .json(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
        .header("accept", "application/json, text/event-stream")
        .await
        .assert_ok();

    Ok(())
}

#[laravel::test]
async fn an_existing_learner_gets_another_token(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.command_args(["tokens:create", user.email.as_str()])
        .await
        .assert_successful();

    assert_eq!(user.api_tokens().count().await?, 1);
    assert_eq!(User::query().count().await?, 1);

    Ok(())
}

#[laravel::test]
async fn it_refuses_something_that_is_not_an_email_address(app: Application) -> laravel::Result<()> {
    app.command("tokens:create nobody")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("not an email address");

    assert_eq!(User::query().count().await?, 0);

    Ok(())
}

#[laravel::test]
async fn tokens_are_listed_and_a_revoked_one_stops_working(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let (claude, plain_text) =
        app::actions::tokens::issue(&user, &app::support::names::Name::new("Claude").unwrap()).await?;
    app::actions::tokens::issue(&user, &app::support::names::Name::new("Cursor").unwrap()).await?;

    app.command_args(["tokens:list", user.email.as_str()])
        .await
        .assert_successful()
        .assert_output_contains("Claude")
        .assert_output_contains("Cursor")
        .assert_output_contains("never");

    let id = claude.id.to_string();
    app.command_args(["tokens:revoke", user.email.as_str(), id.as_str()])
        .await
        .assert_successful();

    assert_eq!(user.api_tokens().count().await?, 1);
    app.post("/mcp")
        .token(&plain_text)
        .json(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
        .header("accept", "application/json, text/event-stream")
        .await
        .assert_status(401);

    Ok(())
}

#[laravel::test]
async fn a_learner_cannot_revoke_someone_elses_token(app: Application) -> laravel::Result<()> {
    let ada = User::factory().create().await?;
    let grace = User::factory().create().await?;
    let (token, _) = app::actions::tokens::issue(&grace, &app::support::names::Name::new("Claude").unwrap()).await?;
    let id = token.id.to_string();

    app.command_args(["tokens:revoke", ada.email.as_str(), id.as_str()])
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("has no token");
    app.command("tokens:list nobody@example.com")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("no learner");

    assert_eq!(grace.api_tokens().count().await?, 1);

    Ok(())
}
