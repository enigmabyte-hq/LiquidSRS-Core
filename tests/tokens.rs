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
