//! Model-based test of retried reviews: a client that sends a review again with the same
//! `request_id` gets the first answer back, and the card is graded once.

mod common;

use std::collections::HashMap;

use app::models::Review;
use app::support::scheduling::Grade;
use laravel::testing::prelude::*;
use proptest::prelude::*;
use serde_json::Value;

use common::{call, learner, refused, samples, try_call};

const CARDS: usize = 3;
const REQUEST_IDS: usize = 4;

#[derive(Clone, Debug)]
struct Sent {
    card: usize,
    grade: Grade,
    request_id: Option<usize>,
}

fn sent() -> impl Strategy<Value = Sent> {
    (
        0..CARDS,
        prop::sample::select(vec![Grade::Again, Grade::Hard, Grade::Good, Grade::Easy]),
        prop::option::weighted(0.8, 0..REQUEST_IDS),
    )
        .prop_map(|(card, grade, request_id)| Sent {
            card,
            grade,
            request_id,
        })
}

fn batches() -> impl Strategy<Value = Vec<Vec<Sent>>> {
    prop::collection::vec(prop::collection::vec(sent(), 1..4), 1..8)
}

#[laravel::test]
async fn a_retried_review_is_recorded_once(app: Application) {
    for (case, batches) in samples(batches()).enumerate() {
        app.travel_back();
        app.travel((100 * case as i64).days());

        let (user, token) = learner().await;
        let cards: Vec<Value> = (0..CARDS)
            .map(|index| json!({ "front": format!("Question {index}"), "back": "Answer" }))
            .collect();
        let created = call(
            &app,
            &token,
            "create_cards",
            json!({ "deck": "Retries", "cards": cards }),
        )
        .await;
        let card_ids: Vec<u64> = serde_json::from_value(created["card_ids"].clone()).unwrap();
        // Request ids are per learner, so each case draws its own.
        let request_id = |index: usize| format!("case-{case}-request-{index}");

        let mut first_answers: HashMap<usize, Value> = HashMap::new();
        let mut expected_reviews = 0;

        for batch in &batches {
            let reviews: Vec<Value> = batch
                .iter()
                .map(|sent| {
                    json!({
                        "card_id": card_ids[sent.card],
                        "grade": sent.grade,
                        "request_id": sent.request_id.map(request_id),
                    })
                })
                .collect();
            let answer = call(&app, &token, "record_reviews", json!({ "reviews": reviews })).await;
            let recorded = answer["recorded"].as_array().unwrap();

            assert_eq!(recorded.len(), batch.len(), "{batches:#?}");

            for (sent, got) in batch.iter().zip(recorded) {
                match sent.request_id {
                    Some(index) => match first_answers.get(&index) {
                        Some(first) => assert_eq!(got, first, "a retry of request {index} in {batches:#?}"),
                        None => {
                            assert_eq!(got["card_id"], card_ids[sent.card]);
                            first_answers.insert(index, got.clone());
                            expected_reviews += 1;
                        }
                    },
                    None => expected_reviews += 1,
                }
            }
        }

        let reviews = Review::query()
            .filter(Review::user_id.eq(user.id))
            .count()
            .await
            .unwrap();

        assert_eq!(reviews, expected_reviews, "{batches:#?}");
    }
}

#[laravel::test]
async fn learners_do_not_share_request_ids(app: Application) {
    let (_, mine) = learner().await;
    let (_, theirs) = learner().await;

    for token in [&mine, &theirs] {
        let created = call(
            &app,
            token,
            "create_cards",
            json!({ "deck": "D", "cards": [{ "front": "Q", "back": "A" }] }),
        )
        .await;
        let answer = call(
            &app,
            token,
            "record_reviews",
            json!({ "reviews": [{ "card_id": created["card_ids"][0], "grade": "good", "request_id": "same" }] }),
        )
        .await;

        assert_eq!(answer["recorded"][0]["card_id"], created["card_ids"][0]);
    }
}

#[laravel::test]
async fn an_overlong_request_id_is_refused_before_anything_is_recorded(app: Application) {
    let (user, token) = learner().await;
    let created = call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "D", "cards": [{ "front": "Q", "back": "A" }] }),
    )
    .await;
    let card_id = &created["card_ids"][0];

    let result = try_call(
        &app,
        &token,
        "record_reviews",
        json!({ "reviews": [
            { "card_id": card_id, "grade": "good", "request_id": "fine" },
            { "card_id": card_id, "grade": "good", "request_id": "x".repeat(101) },
        ] }),
    )
    .await;

    assert!(refused(&result));
    assert_eq!(
        Review::query()
            .filter(Review::user_id.eq(user.id))
            .count()
            .await
            .unwrap(),
        0
    );
}
