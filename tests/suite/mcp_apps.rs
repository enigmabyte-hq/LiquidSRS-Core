//! The study view that MCP Apps hosts show for due cards, the study summary and the deck list.

use laravel::testing::prelude::*;
use serde_json::Value;

use crate::common::{call, learner, try_call};

const FIRST_VIEW: &str = "ui://liquidsrs/study.html";
const MIME_TYPE: &str = "text/html;profile=mcp-app";

async fn view(app: &Application, token: &str) -> String {
    let listed = rpc(app, token, "resources/list", json!({})).await;

    listed["result"]["resources"][0]["uri"].as_str().unwrap().to_owned()
}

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
    assert!(
        resources[0]["uri"]
            .as_str()
            .unwrap()
            .starts_with("ui://liquidsrs/study-")
    );
    assert_eq!(resources[0]["mimeType"], MIME_TYPE);
}

#[laravel::test]
async fn the_view_is_one_self_contained_page(app: Application) {
    let (_, token) = learner().await;
    let view = view(&app, &token).await;

    let read = rpc(&app, &token, "resources/read", json!({ "uri": view })).await;
    let contents = &read["result"]["contents"][0];
    let html = contents["text"].as_str().unwrap();

    assert_eq!(contents["uri"], view);
    assert_eq!(contents["mimeType"], MIME_TYPE);
    assert!(html.starts_with("<!doctype html>"));
    assert!(html.contains("ui/initialize"));
    assert!(contents["_meta"]["ui"].get("csp").is_none());
    let hash = html.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    assert_eq!(
        view,
        format!("ui://liquidsrs/study-{:012x}.html", hash >> 16),
        "the address names the page's FNV-1a hash"
    );
    assert!(
        !html.contains("src=\"http") && !html.contains("href=\"http"),
        "the view loads nothing from the network"
    );
}

#[laravel::test]
async fn earlier_addresses_of_the_view_read_the_current_page(app: Application) {
    let (_, token) = learner().await;
    let current = rpc(
        &app,
        &token,
        "resources/read",
        json!({ "uri": view(&app, &token).await }),
    )
    .await;

    for earlier in [FIRST_VIEW, "ui://liquidsrs/study-0123456789ab.html"] {
        let read = rpc(&app, &token, "resources/read", json!({ "uri": earlier })).await;
        let contents = &read["result"]["contents"][0];

        assert_eq!(contents["uri"], earlier);
        assert_eq!(contents["text"], current["result"]["contents"][0]["text"]);
    }
}

#[laravel::test]
async fn an_unknown_resource_is_not_found(app: Application) {
    let (_, token) = learner().await;

    for uri in [
        "ui://liquidsrs/study-other.html",
        "ui://liquidsrs/study-0123456789.html",
        "ui://liquidsrs/study-0123456789xy.html",
    ] {
        let read = rpc(&app, &token, "resources/read", json!({ "uri": uri })).await;

        assert!(
            read["error"]["message"].as_str().unwrap_or_default().contains(uri),
            "{uri}: {read}"
        );
    }
}

#[laravel::test]
async fn study_tools_name_the_view_and_the_rest_do_not(app: Application) {
    let (_, token) = learner().await;
    let view_uri = view(&app, &token).await;

    let listed = rpc(&app, &token, "tools/list", json!({})).await;

    for tool in listed["result"]["tools"].as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        let view = &tool["_meta"]["ui"]["resourceUri"];

        if [
            "get_due_cards",
            "study_summary",
            "list_decks",
            "get_topics",
            "tutor_state",
        ]
        .contains(&name)
        {
            assert_eq!(view, view_uri.as_str(), "{name}");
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

#[laravel::test]
async fn results_with_a_skill_map_say_the_card_shows_them(app: Application) {
    let (_, token) = learner().await;
    let says_card = |result: &Value| {
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("Hosts with MCP Apps show this result in the LiquidSRS card")
    };
    let save = json!({
        "topic": "Rust",
        "areas": ["Programming"],
        "subskills": [{ "name": "Ownership", "level": 2, "source": "diagnostic" }],
    });

    for arguments in [
        save.clone(),
        json!({ "topic": "Rust", "full": true, "subskills": [{ "name": "Ownership", "level": 3, "source": "review" }] }),
        json!({ "topic": "Rust" }),
        json!({ "topic": "Rust", "brief": true }),
    ] {
        let mut arguments = arguments;
        arguments["full"] = arguments.get("full").cloned().unwrap_or(json!(false));
        let result = try_call(&app, &token, "tutor_state", arguments.clone()).await;

        assert_eq!(result["isError"], false, "{arguments}: {result}");
        assert!(says_card(&result), "{arguments}: {result}");
        assert!(result["structuredContent"]["skill_map"].is_object(), "{arguments}");
        let json: Value = serde_json::from_str(result["content"][1]["text"].as_str().unwrap()).unwrap();
        assert_eq!(json, result["structuredContent"], "{arguments}");
    }

    let read = try_call(&app, &token, "get_topics", json!({ "topic": "Rust" })).await;
    assert!(says_card(&read), "{read}");

    let topics = try_call(&app, &token, "get_topics", json!({})).await;
    assert!(!says_card(&topics));
}
