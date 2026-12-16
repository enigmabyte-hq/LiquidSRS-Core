//! The limit on everything one learner stores: what is counted, what is refused at the limit, and
//! how long a measurement under the limit is trusted.

use app::actions::cards::{self, CardEdit};
use app::actions::{Limit, Refusal, decks};
use app::models::{Card, Deck, User};
use app::support::names::Name;
use app::support::storage;
use laravel::db;
use laravel::testing::prelude::*;
use proptest::prelude::*;
use serde_json::Value;

use crate::common::{call, learner, refused, samples, try_call};

/// Room for a few cards on top of a new learner's token.
const MOST: u64 = 2_000;

fn app_with_a_storage_limit() -> Application {
    app::testing::configure()
        .with_envs([("MOST_STORAGE_BYTES_PER_LEARNER", "2000")])
        .create()
}

fn notes(count: usize) -> Vec<Value> {
    (0..count)
        .map(|index| json!({ "front": format!("Question {index} {}", "?".repeat(40)), "back": "An answer" }))
        .collect()
}

async fn add_cards(app: &Application, token: &str, deck: &str, count: usize) -> Value {
    try_call(
        app,
        token,
        "create_cards",
        json!({ "deck": deck, "cards": notes(count) }),
    )
    .await
}

async fn delete_decks(user: &User) {
    for deck in Deck::query().filter(Deck::user_id.eq(user.id)).get().await.unwrap() {
        decks::delete(user, deck.id).await.unwrap();
    }
}

#[laravel::test]
async fn every_table_a_learner_owns_names_its_learner(_app: Application) -> laravel::Result<()> {
    let uncounted = db::query!(
        "SELECT COALESCE(string_agg(tables.relname::text, ', '), '') FROM pg_class tables
         WHERE tables.relkind = 'r' AND tables.relrowsecurity
           AND tables.relnamespace = current_schema()::regnamespace
           AND NOT EXISTS (
               SELECT 1 FROM pg_attribute columns
               WHERE columns.attrelid = tables.oid AND columns.attname = 'user_id' AND NOT columns.attisdropped
           )"
    )
    .scalar::<String>()
    .await?
    .unwrap_or_default();

    assert_eq!(uncounted, "", "storage doesn't count these tables");

    Ok(())
}

#[laravel::test]
async fn storage_counts_what_a_learner_owns_and_nothing_of_anyone_elses(app: Application) -> laravel::Result<()> {
    let (user, token) = learner().await;
    let (other, other_token) = learner().await;
    let with_a_token = storage::used(user.id).await?;
    let others = storage::used(other.id).await?;
    assert!(with_a_token > 0, "the token is theirs");

    call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "Spanish", "cards": notes(3) }),
    )
    .await;
    let with_cards = storage::used(user.id).await?;
    assert!(with_cards > with_a_token + 3 * 50, "{with_cards} after {with_a_token}");

    let cards = call(&app, &token, "get_due_cards", json!({})).await;
    let card_id = cards["cards"][0]["id"].clone();
    call(
        &app,
        &token,
        "record_reviews",
        json!({ "reviews": [{ "card_id": card_id, "grade": "good" }] }),
    )
    .await;
    let with_a_review = storage::used(user.id).await?;
    assert!(with_a_review > with_cards, "a review is stored too");

    assert_eq!(storage::used(other.id).await?, others);
    call(
        &app,
        &other_token,
        "create_cards",
        json!({ "deck": "French", "cards": notes(1) }),
    )
    .await;
    assert_eq!(storage::used(user.id).await?, with_a_review);

    delete_decks(&user).await;
    assert!(storage::used(user.id).await? < with_cards);

    Ok(())
}

#[laravel::test(app = app_with_a_storage_limit)]
async fn a_full_account_takes_nothing_more_until_some_is_deleted(app: Application) -> laravel::Result<()> {
    let (user, token) = learner().await;
    let (_, other_token) = learner().await;

    let mut added = 0;
    let full = loop {
        let result = add_cards(&app, &token, "Spanish", 2).await;
        if refused(&result) {
            break result;
        }
        added += 2;
        // Measured afresh each time, as it would be once the last measurement is too old.
        app.travel(6.minutes());
        assert!(added < 100, "storage never filled");
    };
    assert!(added > 0, "a new account has room");
    let message = full["content"][0]["text"].as_str().unwrap();
    assert!(
        message.contains("may store up to 0.1 MB") && message.contains("Delete decks, cards or topics"),
        "{message}"
    );
    assert!(storage::used(user.id).await? >= MOST);

    // Nothing that adds is taken: a deck, a topic, an archive.
    let error = decks::create(&user, &Name::new("Another").unwrap(), None)
        .await
        .unwrap_err();
    assert_eq!(Refusal::of(&error).and_then(Refusal::limit), Some(Limit::Storage));
    let topic = try_call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "Rust", "subskills": [{ "name": "Moves", "level": 1 }] }),
    )
    .await;
    assert!(refused(&topic), "{topic}");
    let archive = app::actions::archives::export(&user).await?;
    let error = app::actions::archives::import(&user, &archive).await.unwrap_err();
    assert_eq!(Refusal::of(&error).and_then(Refusal::limit), Some(Limit::Storage));

    // Studying goes on, and so does another learner.
    let due = call(&app, &token, "get_due_cards", json!({})).await;
    let reviewed = try_call(
        &app,
        &token,
        "record_reviews",
        json!({ "reviews": [{ "card_id": due["cards"][0]["id"], "grade": "good" }] }),
    )
    .await;
    assert!(!refused(&reviewed), "{reviewed}");
    assert!(!refused(&add_cards(&app, &other_token, "French", 2).await));

    // A card can still be edited as long as it doesn't grow.
    let card = Card::query().filter(Card::user_id.eq(user.id)).first().await?.unwrap();
    let shorter = CardEdit {
        front: "Shorter".to_owned(),
        back: card.back.clone(),
        html: None,
    };
    assert!(cards::update(&user, card.id, &shorter).await?.is_some());
    let longer = CardEdit {
        front: format!("{} and longer", card.front),
        ..shorter
    };
    let error = cards::update(&user, card.id, &longer).await.unwrap_err();
    assert_eq!(Refusal::of(&error).and_then(Refusal::limit), Some(Limit::Storage));

    // Deleting makes room at once.
    delete_decks(&user).await;
    let result = add_cards(&app, &token, "Spanish", 2).await;
    assert!(!refused(&result), "{result}");

    Ok(())
}

#[laravel::test(app = app_with_a_storage_limit)]
async fn a_measurement_under_the_limit_is_trusted_for_five_minutes(app: Application) -> laravel::Result<()> {
    app.freeze_second();
    let (user, token) = learner().await;

    assert!(!refused(&add_cards(&app, &token, "Spanish", 1).await));
    // Past the limit inside those minutes, and still taken.
    app.travel(4.minutes());
    assert!(!refused(&add_cards(&app, &token, "Spanish", 20).await));
    assert!(storage::used(user.id).await? > MOST);
    app.travel(59.seconds());
    assert!(!refused(&add_cards(&app, &token, "Spanish", 1).await));

    app.travel(1.seconds());
    assert!(refused(&add_cards(&app, &token, "Spanish", 1).await));

    Ok(())
}

#[laravel::test]
async fn a_server_with_no_storage_limit_never_measures(app: Application) -> laravel::Result<()> {
    let (user, token) = learner().await;

    assert!(!refused(&add_cards(&app, &token, "Spanish", 30).await));
    assert!(storage::used(user.id).await? > MOST);
    assert!(!refused(&add_cards(&app, &token, "Spanish", 30).await));

    Ok(())
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Add(usize),
    DeleteEverything,
    Wait(i64),
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let step = prop_oneof![
        5 => (1usize..6).prop_map(Step::Add),
        1 => Just(Step::DeleteEverything),
        3 => (1i64..400).prop_map(Step::Wait),
    ];

    prop::collection::vec(step, 1..16)
}

/// Random adding, deleting and waiting, against a model that knows only two things: what the
/// learner stores now, and until when the last measurement under the limit is trusted.
#[laravel::test(app = app_with_a_storage_limit)]
async fn adding_is_refused_exactly_when_a_fresh_measurement_is_at_the_limit(app: Application) -> laravel::Result<()> {
    app.freeze_second();

    for history in samples(steps()) {
        let (user, token) = learner().await;
        let mut trusted_for: Option<i64> = None;

        for step in &history {
            match *step {
                Step::Add(count) => {
                    let measured = storage::used(user.id).await?;
                    let result = add_cards(&app, &token, "Spanish", count).await;

                    if trusted_for.is_some() {
                        assert!(!refused(&result), "{history:?} at {step:?}: {result}");
                    } else if measured >= MOST {
                        assert!(refused(&result), "{history:?} at {step:?}: {result}");
                        assert_eq!(storage::used(user.id).await?, measured, "a refused call adds nothing");
                    } else {
                        assert!(!refused(&result), "{history:?} at {step:?}: {result}");
                        trusted_for = Some(300);
                    }
                }
                Step::DeleteEverything => delete_decks(&user).await,
                Step::Wait(seconds) => {
                    app.travel(seconds.seconds());
                    trusted_for = trusted_for.map(|left| left - seconds).filter(|left| *left > 0);
                }
            }
        }
    }

    Ok(())
}
