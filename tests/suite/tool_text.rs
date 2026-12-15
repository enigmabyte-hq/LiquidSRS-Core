//! What an assistant reads from the server: the instructions, the tool descriptions and the text
//! in results. It says what each tool does and when it applies, and leaves how to act to the
//! assistant.

use laravel::testing::prelude::*;
use serde_json::Value;

use crate::common::{call, learner};

/// Words that open a sentence telling the assistant what to do rather than saying what a tool does.
const COMMANDS: [&str; 23] = [
    "Ask", "Call", "Check", "Do", "Don't", "Find", "Follow", "Get", "Give", "Group", "Leave", "List", "Make",
    "Mention", "Never", "Pass", "Prefer", "Record", "Reveal", "Review", "Send", "Show", "Use",
];

async fn rpc(app: &Application, token: &str, method: &str, params: Value) -> Value {
    let response = app
        .post("/mcp/v1")
        .token(token)
        .json(json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))
        .header("accept", "application/json, text/event-stream")
        .await;

    response.assert_ok();
    response.json()["result"].clone()
}

async fn instructions(app: &Application, token: &str) -> String {
    let initialized = rpc(
        app,
        token,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "test", "version": "1.0" },
        }),
    )
    .await;

    initialized["instructions"].as_str().unwrap().to_owned()
}

async fn description(app: &Application, token: &str, tool: &str) -> String {
    let listed = rpc(app, token, "tools/list", json!({})).await;
    let found = listed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|listed| listed["name"] == tool)
        .unwrap();

    found["description"].as_str().unwrap().to_owned()
}

fn sentences(text: &str) -> impl Iterator<Item = &str> {
    text.split(['.', ':', ';'])
        .map(str::trim)
        .filter(|sentence| !sentence.is_empty())
}

fn commands(text: &str) -> Vec<&str> {
    sentences(text)
        .filter(|sentence| {
            let first = sentence.split_whitespace().next().unwrap_or_default();
            COMMANDS.contains(&first.trim_matches(|c: char| !c.is_alphanumeric() && c != '\''))
        })
        .collect()
}

fn texts_in(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::String(text) => found.push(text.clone()),
        Value::Array(items) => items.iter().for_each(|item| texts_in(item, found)),
        Value::Object(fields) => {
            for (name, field) in fields {
                if field.is_object()
                    || field.is_array()
                    || matches!(name.as_str(), "description" | "instructions" | "next_step")
                {
                    texts_in(field, found);
                }
            }
        }
        _ => {}
    }
}

#[laravel::test]
async fn the_text_an_assistant_reads_describes_rather_than_commands(app: Application) {
    let (_, token) = learner().await;
    call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "Birds", "cards": [{ "front": "A young swan?", "back": "A cygnet" }] }),
    )
    .await;
    call(
        &app,
        &token,
        "tutor_state",
        json!({
            "topic": "Python",
            "areas": ["Programming"],
            "subskills": [{ "name": "Dictionaries", "level": 3, "concept": "hash maps", "source": "diagnostic" }],
        }),
    )
    .await;

    let mut read = vec![instructions(&app, &token).await];
    texts_in(&rpc(&app, &token, "tools/list", json!({})).await, &mut read);
    for (tool, arguments) in [
        ("get_due_cards", json!({})),
        ("review_decks", json!({})),
        ("tutor_state", json!({ "topic": "Pythn" })),
        ("tutor_state", json!({ "topic": "JavaScript" })),
    ] {
        let result = call(&app, &token, tool, arguments).await;
        for field in ["instructions", "next_step"] {
            if let Some(text) = result[field].as_str() {
                read.push(text.to_owned());
            }
        }
    }

    let commanding: Vec<&str> = read.iter().flat_map(|text| commands(text)).collect();
    assert!(
        commanding.is_empty(),
        "these tell the assistant what to do: {commanding:#?}"
    );
    for text in &read {
        let lower = text.to_lowercase();
        for steering in ["without asking", "prefer ", "other app", "you must", "always "] {
            assert!(!lower.contains(steering), "\"{steering}\" in: {text}");
        }
    }
}

#[laravel::test]
async fn a_request_to_learn_a_subject_is_said_to_belong_in_a_topic(app: Application) {
    let (_, token) = learner().await;

    let instructions = instructions(&app, &token).await;
    assert!(instructions.contains("asks to learn"), "{instructions}");
    assert!(instructions.contains("overview"), "{instructions}");
    assert!(instructions.contains("not a request to learn"), "{instructions}");

    let tutor_state = description(&app, &token, "tutor_state").await;
    assert!(tutor_state.contains("go-ahead"), "{tutor_state}");
    assert!(tutor_state.contains("overview"), "{tutor_state}");

    let create_cards = description(&app, &token, "create_cards").await;
    assert!(create_cards.contains("no topic"), "{create_cards}");
    assert!(create_cards.contains("tutor_state"), "{create_cards}");
}

#[laravel::test]
async fn starting_a_topic_from_an_overview_saves_its_points_as_cards(app: Application) {
    let (_, token) = learner().await;

    let read = call(&app, &token, "tutor_state", json!({ "topic": "Volcanoes" })).await;
    let next_step = read["next_step"].as_str().unwrap();

    assert!(next_step.contains("go-ahead"), "{next_step}");
    assert!(next_step.contains("overview"), "{next_step}");
    assert!(next_step.contains("`cards`"), "{next_step}");
}

#[test]
fn a_sentence_that_opens_with_a_command_is_found() {
    assert_eq!(
        commands("Saves cards. Ask the learner first."),
        ["Ask the learner first"]
    );
    assert_eq!(commands("Leave it out for every deck"), ["Leave it out for every deck"]);
    assert!(commands("Lists the decks: each with its count.").is_empty());
}
