//! A tool call that is refused part of the way through saves none of what it did before then.

mod common;

use app::actions::decks;
use app::models::{Deck, User};
use app::support::database_scope::{self, Outcome};
use app::support::names::Name;
use laravel::testing::prelude::*;
use serde_json::Value;

use common::{call, learner, refused, try_call};

fn app_with_a_card_limit() -> Application {
    app::testing::configure()
        .with_envs([("MOST_CARDS_PER_LEARNER", "3")])
        .create()
}

fn cards(count: usize) -> Value {
    (0..count)
        .map(|index| json!({ "front": format!("Card {index}") }))
        .collect()
}

fn deck_names(decks: &Value) -> Vec<&str> {
    decks["decks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|deck| deck["name"].as_str().unwrap())
        .collect()
}

#[laravel::test(app = app_with_a_card_limit)]
async fn cards_refused_for_a_new_deck_leave_no_deck(app: Application) {
    let (_, token) = learner().await;

    let too_many = try_call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "Spanish", "cards": cards(4) }),
    )
    .await;
    assert!(refused(&too_many), "{too_many}");

    let decks = call(&app, &token, "list_decks", json!({})).await;
    assert_eq!(deck_names(&decks), Vec::<&str>::new());
}

#[laravel::test(app = app_with_a_card_limit)]
async fn a_tutor_save_refused_at_its_cards_leaves_no_topic(app: Application) {
    let (_, token) = learner().await;

    let too_many = try_call(
        &app,
        &token,
        "tutor_state",
        json!({
            "topic": "Rust",
            "subskills": [{ "name": "Ownership", "level": 2 }],
            "cards": cards(4),
        }),
    )
    .await;
    assert!(refused(&too_many), "{too_many}");

    let topics = call(&app, &token, "tutor_state", json!({})).await;
    assert_eq!(topics["skill_maps"], json!([]));

    let decks = call(&app, &token, "list_decks", json!({})).await;
    assert_eq!(deck_names(&decks), Vec::<&str>::new());
}

#[laravel::test(app = app_with_a_card_limit)]
async fn a_refused_save_keeps_the_topic_as_it_was(app: Application) {
    let (_, token) = learner().await;

    call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "Rust", "subskills": [{ "name": "Ownership", "level": 2 }] }),
    )
    .await;

    let too_many = try_call(
        &app,
        &token,
        "tutor_state",
        json!({
            "topic": "Rust",
            "subskills": [{ "name": "Ownership", "level": 5 }, { "name": "Lifetimes", "level": 1 }],
            "notes": "Second session",
            "cards": cards(4),
        }),
    )
    .await;
    assert!(refused(&too_many), "{too_many}");

    let saved = call(&app, &token, "tutor_state", json!({ "topic": "Rust" })).await;
    assert_eq!(
        saved["skill_map"]["subskills"],
        json!([{ "name": "Ownership", "level": 2 }])
    );
    assert_eq!(saved["skill_map"]["notes"], Value::Null);
}

async fn decks_of(user: &User) -> u64 {
    database_scope::within(Some(user), async || user.decks().count().await)
        .await
        .unwrap()
}

async fn add_deck(user: &User, name: &str) -> laravel::Result<Deck> {
    decks::find_or_create(user, &Name::new(name).unwrap()).await
}

#[laravel::test]
async fn work_that_fails_keeps_nothing_it_wrote(_app: Application) {
    let (user, _) = learner().await;

    let failed: laravel::Result<()> = database_scope::within(Some(&user), async || {
        add_deck(&user, "Spanish").await?;

        Err(laravel::abort_with(422, "No room."))
    })
    .await;

    assert_eq!(failed.unwrap_err().to_string(), "No room.");
    assert_eq!(decks_of(&user).await, 0);
}

#[laravel::test]
async fn work_decides_whether_its_writes_are_kept(_app: Application) {
    let (user, _) = learner().await;

    let discarded = database_scope::deciding(Some(&user), async || {
        Ok(Outcome::Discard(add_deck(&user, "Spanish").await?.name))
    })
    .await
    .unwrap();
    assert_eq!(discarded, "Spanish");
    assert_eq!(decks_of(&user).await, 0);

    let kept = database_scope::deciding(Some(&user), async || {
        Ok(Outcome::Keep(add_deck(&user, "French").await?.name))
    })
    .await
    .unwrap();
    assert_eq!(kept, "French");
    assert_eq!(decks_of(&user).await, 1);
}

#[laravel::test]
async fn the_scope_ends_with_the_work_whether_or_not_it_is_kept(_app: Application) {
    let (user, _) = learner().await;

    for keep in [true, false] {
        database_scope::deciding(Some(&user), async || {
            Ok(if keep { Outcome::Keep(()) } else { Outcome::Discard(()) })
        })
        .await
        .unwrap();

        let acting_as = laravel::db::query!("SELECT COALESCE(current_setting('app.user_id', true), '')")
            .scalar::<String>()
            .await
            .unwrap();
        assert_eq!(acting_as.unwrap_or_default(), "", "keep: {keep}");
    }
}
