//! Every MCP tool that reads cards or study progress can be limited to one deck by name.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use laravel::testing::prelude::*;
use proptest::prelude::*;
use serde_json::Value;

use common::{call, learner, refused, samples, try_call};

const DECKS: [&str; 3] = ["Spanish", "Chemistry", "Rust"];

#[laravel::test]
async fn the_summary_counts_only_the_named_deck(app: Application) {
    let (_, token) = learner().await;
    call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "Spanish", "cards": [{ "front": "perro", "back": "dog" }, { "front": "gato", "back": "cat" }] }),
    )
    .await;
    let chemistry = call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "Chemistry", "cards": [{ "front": "Na", "back": "sodium" }] }),
    )
    .await;
    call(
        &app,
        &token,
        "record_reviews",
        json!({ "reviews": [{ "card_id": chemistry["card_ids"][0], "grade": "again" }] }),
    )
    .await;

    let spanish = call(&app, &token, "study_summary", json!({ "deck": "Spanish" })).await;
    let chemistry = call(&app, &token, "study_summary", json!({ "deck": "Chemistry" })).await;
    let all = call(&app, &token, "study_summary", json!({})).await;

    assert_eq!(
        (spanish["total_cards"].clone(), spanish["reviews_today"].clone()),
        (json!(2), json!(0))
    );
    assert_eq!(spanish["streak_days"], 0);
    assert_eq!(
        (chemistry["total_cards"].clone(), chemistry["reviews_today"].clone()),
        (json!(1), json!(1))
    );
    assert_eq!(chemistry["streak_days"], 1);
    assert_eq!(
        (all["total_cards"].clone(), all["reviews_today"].clone()),
        (json!(3), json!(1))
    );
}

#[laravel::test]
async fn a_deck_the_learner_does_not_have_is_refused(app: Application) {
    let (_, token) = learner().await;
    let (_, stranger) = learner().await;
    call(
        &app,
        &stranger,
        "create_cards",
        json!({ "deck": "Theirs", "cards": [{ "front": "Q", "back": "A" }] }),
    )
    .await;

    for (tool, arguments) in [
        ("study_summary", json!({ "deck": "Theirs" })),
        ("get_due_cards", json!({ "deck": "Theirs" })),
        ("search_cards", json!({ "query": "Q", "deck": "Theirs" })),
    ] {
        let result = try_call(&app, &token, tool, arguments).await;

        assert!(refused(&result), "{tool}: {result}");
        assert!(
            result["content"][0]["text"].as_str().unwrap().contains("list_decks"),
            "{tool}: {result}"
        );
    }
}

/// Cards spread over decks at random, some of them reviewed. Learner one's decks and a stranger's
/// deck of the same name share every front, so only the deck and the owner tell them apart.
#[derive(Clone, Debug)]
struct Spread {
    cards: Vec<(usize, Option<&'static str>)>,
    strangers_deck: usize,
}

fn spread() -> impl Strategy<Value = Spread> {
    let grade = prop::option::of(prop::sample::select(vec!["again", "hard", "good", "easy"]));

    (prop::collection::vec((0..DECKS.len(), grade), 1..10), 0..DECKS.len())
        .prop_map(|(cards, strangers_deck)| Spread { cards, strangers_deck })
}

#[laravel::test]
async fn each_deck_sees_only_its_own_cards_and_the_decks_add_up(app: Application) {
    for (case, spread) in samples(spread()).enumerate() {
        app.travel_back();
        app.freeze_second();
        app.travel((100 * case as i64).days());

        let (_, token) = learner().await;
        let (_, stranger) = learner().await;
        let mut deck_of = BTreeMap::new();

        for (index, &(deck, grade)) in spread.cards.iter().enumerate() {
            let created = call(
                &app,
                &token,
                "create_cards",
                json!({ "deck": DECKS[deck], "cards": [{ "front": format!("shared front {index}"), "back": "back" }] }),
            )
            .await;
            let id = created["card_ids"][0].as_u64().unwrap();
            deck_of.insert(id, deck);

            if let Some(grade) = grade {
                call(
                    &app,
                    &token,
                    "record_reviews",
                    json!({ "reviews": [{ "card_id": id, "grade": grade }] }),
                )
                .await;
            }
        }
        call(
            &app,
            &stranger,
            "create_cards",
            json!({ "deck": DECKS[spread.strangers_deck], "cards": [{ "front": "shared front 0", "back": "back" }] }),
        )
        .await;

        let ids = |value: &Value, field: &str| -> BTreeSet<u64> {
            value[field]
                .as_array()
                .unwrap()
                .iter()
                .map(|card| card["id"].as_u64().unwrap())
                .collect()
        };
        let all = call(&app, &token, "study_summary", json!({})).await;
        let all_due = ids(
            &call(&app, &token, "get_due_cards", json!({ "new_cards": 100 })).await,
            "cards",
        );
        let mut totals = (0, 0, 0);
        let mut due_union = BTreeSet::new();
        let mut found_union = BTreeSet::new();

        for (deck, name) in DECKS.iter().enumerate() {
            let own: BTreeSet<u64> = deck_of.iter().filter(|&(_, &d)| d == deck).map(|(&id, _)| id).collect();

            if own.is_empty() {
                let result = try_call(&app, &token, "study_summary", json!({ "deck": name })).await;
                assert!(refused(&result), "{name} has no cards here: {spread:?}");
                continue;
            }

            let summary = call(&app, &token, "study_summary", json!({ "deck": name })).await;
            let due = ids(
                &call(&app, &token, "get_due_cards", json!({ "deck": name, "new_cards": 100 })).await,
                "cards",
            );
            let found = ids(
                &call(
                    &app,
                    &token,
                    "search_cards",
                    json!({ "query": "shared front", "deck": name, "limit": 50 }),
                )
                .await,
                "cards",
            );
            let reviewed = spread
                .cards
                .iter()
                .filter(|(d, grade)| *d == deck && grade.is_some())
                .count();

            assert!(due.is_subset(&own), "{name}: due {due:?} outside {own:?} in {spread:?}");
            assert_eq!(found, own, "{name}: search in {spread:?}");
            assert_eq!(summary["total_cards"], own.len(), "{name}: {spread:?}");
            assert_eq!(summary["reviews_today"], reviewed, "{name}: {spread:?}");
            assert_eq!(summary["streak_days"], u32::from(reviewed > 0), "{name}: {spread:?}");
            for slip in summary["slipping"].as_array().unwrap() {
                assert!(
                    own.contains(&slip["card_id"].as_u64().unwrap()),
                    "{name}: {summary} in {spread:?}"
                );
            }

            totals.0 += summary["total_cards"].as_u64().unwrap();
            totals.1 += summary["due_now"].as_u64().unwrap();
            totals.2 += summary["reviews_today"].as_u64().unwrap();
            due_union.extend(due);
            found_union.extend(found);
        }

        let whole = (
            all["total_cards"].as_u64().unwrap(),
            all["due_now"].as_u64().unwrap(),
            all["reviews_today"].as_u64().unwrap(),
        );
        assert_eq!(totals, whole, "{spread:?}");
        assert_eq!(due_union, all_due, "{spread:?}");
        assert_eq!(found_union, deck_of.keys().copied().collect(), "{spread:?}");
    }
}
