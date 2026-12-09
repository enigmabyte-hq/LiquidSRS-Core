//! Model-based test of study rounds: every due review first, then new cards up to what's left of
//! the day's allowance, unless the learner chose their own numbers.

mod common;

use laravel::testing::prelude::*;
use proptest::prelude::*;
use serde_json::Value;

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
    let reviews: Vec<Value> = card_ids
        .iter()
        .map(|id| json!({ "card_id": id, "grade": grade }))
        .collect();
    call(app, token, "record_reviews", json!({ "reviews": reviews })).await;
}

#[laravel::test]
async fn a_round_is_every_due_review_then_the_days_new_cards(app: Application) {
    for (index, case) in samples(cases()).enumerate() {
        app.travel_back();
        app.travel((1_000 * index as i64).days());

        let (_, token) = learner().await;
        let mut card_ids = Vec::new();
        if case.cards > 0 {
            let notes: Vec<Value> = (0..case.cards)
                .map(|n| json!({ "front": format!("Q{n}"), "back": "A" }))
                .collect();
            let created = call(&app, &token, "create_cards", json!({ "deck": "Round", "cards": notes })).await;
            card_ids = serde_json::from_value(created["card_ids"].clone()).unwrap();
        }

        // Reviewed long ago, so due again now.
        grade(&app, &token, &card_ids[..case.reviewed_before], "good").await;
        app.travel(500.days());
        app.travel(12.hours());
        // Started today, and due again within minutes.
        let started = &card_ids[case.reviewed_before..case.reviewed_before + case.started_today];
        grade(&app, &token, started, "again").await;
        app.travel(30.minutes());

        let mut arguments = json!({});
        if let Some(reviews) = case.reviews {
            arguments["limit"] = json!(reviews);
        }
        if let Some(new_cards) = case.new_cards {
            arguments["new_cards"] = json!(new_cards);
        }
        let round = call(&app, &token, "get_due_cards", arguments).await;

        let reviews_due = (case.reviewed_before + case.started_today) as u64;
        let unstudied = (case.cards - case.reviewed_before - case.started_today) as u64;
        let left_today = ALLOWANCE.saturating_sub(case.started_today as u64);
        let reviews = case.reviews.unwrap_or(reviews_due).min(reviews_due);
        let new_cards = case.new_cards.unwrap_or(left_today).min(unstudied);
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
}
