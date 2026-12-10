//! What the model-based and property-based tests share: learners, MCP calls and the random runner.

#![allow(dead_code)]

use app::models::User;
use laravel::testing::prelude::*;
use proptest::strategy::{Strategy, ValueTree};
use proptest::test_runner::{Config, TestRunner};
use serde_json::Value;

/// How many random cases each test plays. Raise it with `LIQUIDSRS_TEST_CASES` for a longer run.
pub fn cases() -> u32 {
    std::env::var("LIQUIDSRS_TEST_CASES")
        .ok()
        .and_then(|cases| cases.parse().ok())
        .unwrap_or(24)
}

/// Draws `cases()` values from `strategy`, from a seed that changes every run.
pub fn samples<S: Strategy>(strategy: S) -> impl Iterator<Item = S::Value> {
    let mut runner = TestRunner::new(Config::default());

    (0..cases()).map(move |_| strategy.new_tree(&mut runner).unwrap().current())
}

pub async fn learner() -> (User, String) {
    let user = User::factory().create().await.unwrap();
    let (_, token) = app::actions::tokens::issue(&user, &app::support::names::Name::new("Claude").unwrap())
        .await
        .unwrap();

    (user, token)
}

/// Calls a tool and returns its result, whether or not the tool accepted the call.
pub async fn try_call(app: &Application, token: &str, name: &str, arguments: Value) -> Value {
    let response = app
        .post("/mcp/v1")
        .token(token)
        .json(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments },
        }))
        .header("accept", "application/json, text/event-stream")
        .await;

    response.assert_ok();
    response.json()["result"].clone()
}

/// Calls a tool that must accept the call and returns its structured output.
pub async fn call(app: &Application, token: &str, name: &str, arguments: Value) -> Value {
    let result = try_call(app, token, name, arguments.clone()).await;

    assert_eq!(result["isError"], false, "{name} refused {arguments}: {result}");

    result["structuredContent"].clone()
}

/// Whether a tool refused the call as invalid, as opposed to failing inside.
pub fn refused(result: &Value) -> bool {
    let refused = result["isError"] == true;

    if refused {
        let message = result["content"][0]["text"].as_str().unwrap_or_default();
        assert!(
            !message.contains("could not complete"),
            "the tool failed inside: {result}"
        );
    }

    refused
}
