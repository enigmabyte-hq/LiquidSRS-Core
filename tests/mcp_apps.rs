//! The study view that MCP Apps hosts show for due cards, the study summary and the deck list.

mod common;

use laravel::testing::prelude::*;
use serde_json::Value;

use common::{call, learner};

const VIEW: &str = "ui://liquidsrs/study.html";
const MIME_TYPE: &str = "text/html;profile=mcp-app";

async fn rpc(app: &Application, token: &str, method: &str, params: Value) -> Value {
    let response = app
        .post("/mcp/v1")
        .token(token)
        .json(json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))
        .header("accept", "application/json, text/event-stream")
        .await;

    response.assert_ok();
    response.json()
}

#[laravel::test]
async fn the_server_offers_the_apps_extension_and_its_view(app: Application) {
    let (_, token) = learner().await;

    let initialized = rpc(
        &app,
        &token,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": { "extensions": { "io.modelcontextprotocol/ui": { "mimeTypes": [MIME_TYPE] } } },
            "clientInfo": { "name": "test", "version": "1.0" },
        }),
    )
    .await;
    let capabilities = &initialized["result"]["capabilities"];

    assert_eq!(
        capabilities["extensions"]["io.modelcontextprotocol/ui"]["mimeTypes"],
        json!([MIME_TYPE])
    );
    assert!(capabilities["resources"].is_object());

    let listed = rpc(&app, &token, "resources/list", json!({})).await;
    let resources = listed["result"]["resources"].as_array().unwrap();

    assert_eq!(resources.len(), 1);
    assert_eq!(resources[0]["uri"], VIEW);
    assert_eq!(resources[0]["mimeType"], MIME_TYPE);
}

#[laravel::test]
async fn the_view_is_one_self_contained_page(app: Application) {
    let (_, token) = learner().await;

    let read = rpc(&app, &token, "resources/read", json!({ "uri": VIEW })).await;
    let contents = &read["result"]["contents"][0];
    let html = contents["text"].as_str().unwrap();

    assert_eq!(contents["uri"], VIEW);
    assert_eq!(contents["mimeType"], MIME_TYPE);
    assert!(html.starts_with("<!doctype html>"));
    assert!(html.contains("ui/initialize"));
    assert!(contents["_meta"]["ui"].get("csp").is_none());
    assert!(
        !html.contains("src=\"http") && !html.contains("href=\"http"),
        "the view loads nothing from the network"
    );
}

#[laravel::test]
async fn an_unknown_resource_is_not_found(app: Application) {
    let (_, token) = learner().await;

    let read = rpc(
        &app,
        &token,
        "resources/read",
        json!({ "uri": "ui://liquidsrs/other.html" }),
    )
    .await;

    assert!(
        read["error"]["message"]
            .as_str()
            .unwrap()
            .contains("ui://liquidsrs/other.html")
    );
}

#[laravel::test]
async fn study_tools_name_the_view_and_the_rest_do_not(app: Application) {
    let (_, token) = learner().await;

    let listed = rpc(&app, &token, "tools/list", json!({})).await;

    for tool in listed["result"]["tools"].as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        let view = &tool["_meta"]["ui"]["resourceUri"];

        if ["get_due_cards", "study_summary", "list_decks", "tutor_state"].contains(&name) {
            assert_eq!(view, VIEW, "{name}");
        } else {
            assert!(view.is_null(), "{name} names a view");
        }
    }
}

#[laravel::test]
async fn due_cards_carry_what_the_view_shows(app: Application) {
    let (_, token) = learner().await;
    let html = "<p>What is this?</p><p class=\"answer\">A cell</p>";

    call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "Biology", "cards": [
            { "front": "Plain", "back": "Card" },
            { "kind": "custom", "front": "Custom", "back": "Card", "html": html },
        ] }),
    )
    .await;

    let due = call(&app, &token, "get_due_cards", json!({})).await;
    let cards = due["cards"].as_array().unwrap();

    assert!(cards[0].get("html").is_none());
    assert_eq!(cards[1]["html"], html);

    for card in cards {
        let intervals = &card["next_intervals_days"];
        let days: Vec<f64> = ["again", "hard", "good", "easy"]
            .iter()
            .map(|grade| intervals[grade].as_f64().unwrap())
            .collect();

        assert!(days.windows(2).all(|pair| pair[0] <= pair[1]), "{intervals}");
        assert!(days[0] > 0.0);
    }
}
