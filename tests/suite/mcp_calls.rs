//! How many tool calls a learner's assistants may make over MCP in a minute, and how requests to
//! the MCP address are counted.

use std::num::NonZeroU64;

use app::config::limits::Limits;
use app::support::limits::LearnerLimits;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use proptest::prelude::*;
use serde_json::Value;

use crate::common::{learner, samples, try_call};

/// An application whose learners may each make `id % 5 + 1` tool calls a minute.
fn app_with_calls_by_learner() -> Application {
    app::testing::configure()
        .with_services(|app| {
            app.singleton(async |_| {
                Ok(LearnerLimits::new(async |user_id: u64| {
                    let mut limits = laravel::config().section::<Limits>().clone();
                    limits.most_mcp_calls_per_minute = NonZeroU64::new(most_calls(user_id));

                    Ok(limits)
                }))
            });
        })
        .create()
}

fn most_calls(user_id: u64) -> u64 {
    user_id % 5 + 1
}

async fn answered(app: &Application, token: &str) -> bool {
    try_call(app, token, "list_decks", json!({})).await["isError"] == false
}

async fn list_tools(app: &Application, token: &str) -> TestResponse {
    app.post("/mcp")
        .token(token)
        .json(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
        .header("accept", "application/json, text/event-stream")
        .await
}

#[laravel::test(app = app_with_calls_by_learner)]
async fn past_the_limit_a_tool_says_how_long_to_wait_and_changes_nothing(app: Application) {
    app.freeze_second();
    let (user, token) = learner().await;
    let most = most_calls(user.id);

    for _ in 0..most {
        assert!(answered(&app, &token).await);
    }

    let refused = try_call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "Biology", "cards": [{ "front": "Powerhouse of the cell?", "back": "Mitochondria" }] }),
    )
    .await;
    let message = refused["content"][0]["text"].as_str().unwrap();

    assert_eq!(refused["isError"], true);
    assert!(message.contains(&format!("{most} call")), "{message}");
    assert!(message.contains("Wait "), "{message}");
    assert!(message.contains("second"), "{message}");

    app.travel(1.minute());

    let decks = try_call(&app, &token, "list_decks", json!({})).await;
    assert_eq!(decks["isError"], false);
    assert_eq!(decks["structuredContent"]["decks"], json!([]));
}

/// The message counts in words a person reads: "1 call", "2 calls", "1 second", "12 seconds".
#[laravel::test(app = app_with_calls_by_learner)]
async fn the_wait_message_says_one_call_or_several(app: Application) {
    app.freeze_second();
    let mut seen = Vec::new();

    while seen.len() < 2 {
        let (user, token) = learner().await;
        let most = most_calls(user.id);
        if seen.contains(&(most == 1)) {
            continue;
        }
        seen.push(most == 1);

        for _ in 0..most {
            assert!(answered(&app, &token).await);
        }
        let refused = try_call(&app, &token, "list_decks", json!({})).await;
        let message = refused["content"][0]["text"].as_str().unwrap();
        let calls = if most == 1 {
            "1 call".to_owned()
        } else {
            format!("{most} calls")
        };

        assert!(message.contains(&format!("can make {calls} to LiquidSRS")), "{message}");
        let wait = message
            .split("Wait ")
            .nth(1)
            .and_then(|rest| rest.split(',').next())
            .unwrap();
        let seconds: u64 = wait.split(' ').next().unwrap().parse().unwrap();
        let unit = if seconds == 1 { "second" } else { "seconds" };
        assert_eq!(wait, format!("{seconds} {unit}"), "{message}");
    }
}

#[laravel::test(app = app_with_calls_by_learner)]
async fn only_tool_calls_count_and_only_for_the_learner_who_made_them(app: Application) {
    app.freeze_second();
    let (user, token) = learner().await;
    let (_, other) = learner().await;

    for _ in 0..10 {
        list_tools(&app, &token).await.assert_ok();
    }
    for _ in 0..most_calls(user.id) {
        assert!(answered(&app, &token).await);
    }

    assert!(!answered(&app, &token).await);
    assert!(answered(&app, &other).await);
    list_tools(&app, &token).await.assert_ok();
}

/// A learner's tokens share one count.
#[laravel::test(app = app_with_calls_by_learner)]
async fn a_second_token_gets_no_calls_of_its_own(app: Application) {
    app.freeze_second();
    let (user, token) = learner().await;
    let (_, second) = app::actions::tokens::issue(&user, &app::support::names::Name::new("Phone").unwrap())
        .await
        .unwrap();

    for _ in 0..most_calls(user.id) {
        assert!(answered(&app, &token).await);
    }

    assert!(!answered(&app, &second).await);
}

/// However the calls fall across the minutes, a learner gets exactly their number in a minute that
/// starts with none used, and a whole minute later has them all again.
#[laravel::test(app = app_with_calls_by_learner)]
async fn each_learner_gets_exactly_their_calls_each_minute(app: Application) {
    app.freeze_second();

    for minutes in samples(prop::collection::vec(0u64..9, 1..4)) {
        let (user, token) = learner().await;
        let most = most_calls(user.id);

        for tried in minutes {
            let mut made = 0;
            for _ in 0..tried {
                made += u64::from(answered(&app, &token).await);
            }

            assert_eq!(made, tried.min(most));
            app.travel(1.minute());
        }
    }
}

#[laravel::test]
async fn without_a_limit_tool_calls_are_not_held_back(app: Application) {
    app.freeze_second();
    let (_, token) = learner().await;

    for _ in 0..130 {
        assert!(answered(&app, &token).await);
    }
}

#[laravel::test]
async fn a_learners_requests_of_any_kind_stop_at_600_a_minute(app: Application) {
    app.freeze_second();
    let (_, token) = learner().await;
    let (_, other) = learner().await;

    for _ in 0..600 {
        list_tools(&app, &token).await.assert_ok();
    }

    list_tools(&app, &token).await.assert_status(429);
    list_tools(&app, &other).await.assert_ok();
}

#[laravel::test]
async fn requests_without_a_known_token_stop_at_120_a_minute_and_hold_no_learner_back(app: Application) {
    app.freeze_second();
    let (_, token) = learner().await;

    for _ in 0..120 {
        app.post("/mcp")
            .token("lsrs_unknown")
            .json(json!({}))
            .await
            .assert_unauthorized();
    }

    app.post("/mcp")
        .token("lsrs_unknown")
        .json(json!({}))
        .await
        .assert_status(429);
    assert!(answered(&app, &token).await);
}

/// The study card tries a grade again unless the server marks the answer as a refusal, so only a
/// call that would be refused again carries the mark.
#[laravel::test(app = app_with_two_reviews_a_day)]
async fn a_refusal_is_marked_and_a_wait_is_not(app: Application) {
    app.freeze_second();
    let (_, token) = learner().await;
    let cards: Vec<Value> = (0..3)
        .map(|n| json!({ "front": format!("front {n}"), "back": "back" }))
        .collect();
    let made = try_call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "Biology", "cards": cards }),
    )
    .await;
    let mut answers = Vec::new();
    for id in made["structuredContent"]["card_ids"].as_array().unwrap() {
        let review = json!({ "reviews": [{ "card_id": id, "grade": "good" }] });
        answers.push(try_call(&app, &token, "record_reviews", review).await);
    }
    let waiting = try_call(&app, &token, "list_decks", json!({})).await;

    let marked = |answer: &Value| (answer["isError"] == true, answer["_meta"]["liquidsrs/refused"] == true);
    let answers: Vec<_> = answers.iter().map(marked).collect();
    assert_eq!(answers, [(false, false), (false, false), (true, true)]);
    assert_eq!(marked(&waiting), (true, false));
}

fn app_with_two_reviews_a_day() -> Application {
    app::testing::configure()
        .with_config(|config, _| {
            let limits = config.section_mut::<Limits>();
            limits.most_reviews_per_day = NonZeroU64::new(2);
            limits.most_mcp_calls_per_minute = NonZeroU64::new(4);
        })
        .create()
}
