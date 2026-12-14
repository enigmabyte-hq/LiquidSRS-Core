//! The server makes no outgoing requests of its own. Feedback goes out only when the learner
//! agrees to share it, and sync only when the learner's account was linked with `sync:link` and
//! `sync` is run; nothing runs on a schedule.

use laravel::http::client;
use laravel::testing::prelude::*;

use crate::common::{call, try_call};

/// A learner uses every tool, the archive API and the commands on a server that was never set up
/// to send anything, and the server sends nothing.
#[laravel::test]
async fn a_server_left_as_installed_sends_nothing(app: Application) {
    let http = client::fake();
    let (user, token) = crate::common::learner().await;

    let listed = app
        .post("/mcp/v1")
        .token(&token)
        .json(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
        .header("accept", "application/json, text/event-stream")
        .await;
    listed.assert_ok();
    let tools: Vec<String> = listed.json()["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect();

    call(
        &app,
        &token,
        "create_cards",
        json!({
            "deck": "Biology",
            "cards": [
                { "front": "Powerhouse of the cell?", "back": "The mitochondrion" },
                { "kind": "cloze", "front": "{{c1::DNA}} is transcribed into {{c2::RNA}}." },
            ],
        }),
    )
    .await;
    let due = call(&app, &token, "get_due_cards", json!({})).await;
    let card_id = due["cards"][0]["id"].as_u64().unwrap();
    call(
        &app,
        &token,
        "record_reviews",
        json!({ "reviews": [{ "card_id": card_id, "grade": "good" }] }),
    )
    .await;
    call(&app, &token, "search_cards", json!({ "query": "cell" })).await;
    call(
        &app,
        &token,
        "tutor_state",
        json!({
            "topic": "Cells",
            "subskills": [{ "name": "Organelles", "level": 2, "status": "learning" }],
        }),
    )
    .await;
    assert_eq!(
        call(&app, &token, "send_feedback", json!({ "message": "Lovely" })).await,
        json!({ "status": "choose" })
    );
    call(
        &app,
        &token,
        "send_feedback",
        json!({ "message": "Lovely", "share_with_liquidsrs": false }),
    )
    .await;
    call(&app, &token, "send_feedback", json!({ "message": "Still lovely" })).await;
    for tool in &tools {
        try_call(&app, &token, tool, json!({})).await;
    }

    let archive = app.get("/api/v1/archive").token(&token).await;
    archive.assert_ok();
    app.post("/api/v1/archive")
        .token(&token)
        .json(archive.json())
        .await
        .assert_ok();

    app.command_args(["sync", user.email.as_str()])
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("isn't linked to a server");
    app.command_args(["tokens:list", user.email.as_str()])
        .await
        .assert_successful();

    http.assert_nothing_sent();
}

#[laravel::test]
async fn nothing_is_scheduled(app: Application) {
    app.command("schedule:list --json")
        .await
        .assert_successful()
        .assert_output_contains("[]");
}
