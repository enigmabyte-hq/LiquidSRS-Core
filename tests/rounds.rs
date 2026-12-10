//! Model-based test of study rounds: every due review first, then new cards up to what's left of
//! the day's allowance, unless the learner chose their own numbers.

mod common;

use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use proptest::prelude::*;
use serde_json::Value;

use app::actions::study::MOST_CARDS_PER_ROUND;
use common::{call, learner, samples};

const ALLOWANCE: u64 = 20;

#[derive(Clone, Debug)]
struct Case {
    cards: usize,
    reviewed_before: usize,
    started_today: usize,
    reviews: Option<u64>,
    new_cards: Option<u64>,
}

fn cases() -> impl Strategy<Value = Case> {
    (0usize..45)
        .prop_flat_map(|cards| (Just(cards), 0..=cards))
        .prop_flat_map(|(cards, reviewed_before)| (Just(cards), Just(reviewed_before), 0..=(cards - reviewed_before)))
        .prop_flat_map(|(cards, reviewed_before, started_today)| {
            (
                Just(cards),
                Just(reviewed_before),
                Just(started_today),
                prop::option::of(1u64..40),
                prop::option::of(0u64..40),
            )
        })
        .prop_map(|(cards, reviewed_before, started_today, reviews, new_cards)| Case {
            cards,
            reviewed_before,
            started_today,
            reviews,
            new_cards,
        })
}

async fn grade(app: &Application, token: &str, card_ids: &[u64], grade: &str) {
    if card_ids.is_empty() {
        return;
    }
    for chunk in card_ids.chunks(100) {
        let reviews: Vec<Value> = chunk
            .iter()
            .map(|id| json!({ "card_id": id, "grade": grade }))
            .collect();
        call(app, token, "record_reviews", json!({ "reviews": reviews })).await;
    }
}

/// Puts the clock at 06:00 on a day of its own for each case, so that "today" after a case's
/// 12 hours and 30 minutes is the same day whatever time the tests run.
fn start_case(app: &Application, index: usize) {
    let start: Timestamp = "2030-01-01T06:00:00Z".parse().unwrap();

    app.travel_to(start);
    app.travel((1_000 * index as i64).days());
}

/// Plays `case` for a new learner and checks the round against the model.
async fn play(app: &Application, case: &Case, allowance: u64) {
    let (_, token) = learner().await;
    let mut card_ids: Vec<u64> = Vec::new();
    for start in (0..case.cards).step_by(100) {
        let notes: Vec<Value> = (start..case.cards.min(start + 100))
            .map(|n| json!({ "front": format!("Q{n}"), "back": "A" }))
            .collect();
        let created = call(app, &token, "create_cards", json!({ "deck": "Round", "cards": notes })).await;
        card_ids.extend(serde_json::from_value::<Vec<u64>>(created["card_ids"].clone()).unwrap());
    }

    // Reviewed long ago, so due again now.
    grade(app, &token, &card_ids[..case.reviewed_before], "good").await;
    app.travel(500.days());
    app.travel(12.hours());
    // Started today, and due again within minutes.
    let started = &card_ids[case.reviewed_before..case.reviewed_before + case.started_today];
    grade(app, &token, started, "again").await;
    app.travel(30.minutes());

    let mut arguments = json!({});
    if let Some(reviews) = case.reviews {
        arguments["limit"] = json!(reviews);
    }
    if let Some(new_cards) = case.new_cards {
        arguments["new_cards"] = json!(new_cards);
    }
    let round = call(app, &token, "get_due_cards", arguments).await;

    let reviews_due = (case.reviewed_before + case.started_today) as u64;
    let unstudied = (case.cards - case.reviewed_before - case.started_today) as u64;
    let left_today = allowance.saturating_sub(case.started_today as u64);
    let reviews = case
        .reviews
        .unwrap_or(reviews_due)
        .min(reviews_due)
        .min(MOST_CARDS_PER_ROUND);
    let new_cards = case
        .new_cards
        .unwrap_or(left_today)
        .min(MOST_CARDS_PER_ROUND - reviews)
        .min(unstudied);
    let left_after = left_today.saturating_sub(new_cards);
    let more_waiting = (case.reviews.is_none() && reviews < reviews_due)
        || (case.new_cards.is_none() && unstudied > new_cards && left_after > 0);

    let cards = round["cards"].as_array().unwrap();
    let reps: Vec<i64> = cards.iter().map(|card| card["reps"].as_i64().unwrap()).collect();

    assert_eq!(round["reviews_due"], reviews_due, "{case:?}");
    assert_eq!(
        reps.iter().filter(|&&reps| reps > 0).count() as u64,
        reviews,
        "{case:?}"
    );
    assert_eq!(
        reps.iter().filter(|&&reps| reps == 0).count() as u64,
        new_cards,
        "{case:?}"
    );
    assert!(
        reps.windows(2).all(|pair| !(pair[0] == 0 && pair[1] > 0)),
        "reviews come first: {case:?}"
    );
    assert_eq!(round["new_cards_left_today"], left_after, "{case:?}");
    assert_eq!(round["more_waiting"], more_waiting, "{case:?}");
}

#[laravel::test]
async fn a_round_is_every_due_review_then_the_days_new_cards(app: Application) {
    for (index, case) in samples(cases()).enumerate() {
        start_case(&app, index);

        play(&app, &case, ALLOWANCE).await;
    }
}

fn large_allowance() -> Application {
    app::testing::configure().with_env("NEW_CARDS_PER_DAY", "250").create()
}

/// A round holds at most 200 cards, and says when more are waiting past them.
#[laravel::test(app = large_allowance)]
async fn a_round_stops_at_its_most_cards(app: Application) {
    let case = |cards, reviewed_before, started_today| Case {
        cards,
        reviewed_before,
        started_today,
        reviews: None,
        new_cards: None,
    };
    let cases = [
        // More reviews due than a round holds.
        case(201, 201, 0),
        // Reviews leave room for only some of the new cards.
        case(202, 199, 0),
        case(203, 150, 49),
        // New cards alone fill the round.
        case(201, 0, 0),
        // Exactly a round's worth.
        case(200, 120, 0),
    ];

    for (index, case) in cases.iter().enumerate() {
        start_case(&app, index);

        play(&app, case, 250).await;
    }
}
