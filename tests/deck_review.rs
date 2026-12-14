//! Reviewing a learner's decks: what made each card, which cards look worth a second look, and
//! the part of the upgrade guide newer than the oldest card.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use app::actions::deck_review::{self, Filter, MadeBy};
use app::models::{Card, CardState, User};
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use proptest::prelude::*;
use serde_json::Value;

use common::{call, learner, samples, try_call};

fn numbers(version: &str) -> Vec<u64> {
    version.split('.').map(|part| part.parse().unwrap()).collect()
}

async fn make(app: &Application, token: &str, deck: &str, fronts: &[&str], model: Option<&str>) -> Vec<u64> {
    let cards: Vec<Value> = fronts
        .iter()
        .map(|front| json!({ "front": front, "back": "answer" }))
        .collect();
    let mut arguments = json!({ "deck": deck, "cards": cards });
    if let Some(model) = model {
        arguments["model"] = json!(model);
    }

    call(app, token, "create_cards", arguments).await["card_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_u64().unwrap())
        .collect()
}

fn ids(cards: &Value) -> Vec<u64> {
    cards
        .as_array()
        .unwrap()
        .iter()
        .map(|card| card["id"].as_u64().unwrap())
        .collect()
}

#[test]
fn the_upgrade_guide_has_a_section_per_release_in_order() {
    let all = deck_review::upgrade_guide(None);

    assert!(!all.is_empty());
    for section in &all {
        assert_eq!(numbers(&section.version).len(), 3, "{}", section.version);
        assert!(section.guide.contains("### Added"), "{}", section.version);
        assert!(
            section.guide.contains("### Improving older items"),
            "{}",
            section.version
        );
    }
    let versions: Vec<Vec<u64>> = all.iter().map(|section| numbers(&section.version)).collect();
    let mut sorted = versions.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(versions, sorted, "oldest release first, each once");

    let newest = all.last().unwrap().version.clone();
    assert!(deck_review::upgrade_guide(Some(&newest)).is_empty());
    proptest!(|(major in 0u64..2, minor in 0u64..6, patch in 0u64..3)| {
        let oldest = format!("{major}.{minor}.{patch}");
        let given = deck_review::upgrade_guide(Some(&oldest));
        let newer: Vec<_> = all.iter().filter(|section| numbers(&section.version) > vec![major, minor, patch]).cloned().collect();
        prop_assert_eq!(given, newer);
    });
}

#[laravel::test]
async fn a_review_says_what_made_each_decks_cards(app: Application) {
    let (user, token) = learner().await;
    make(&app, &token, "Spanish", &["uno", "dos"], Some("claude-haiku-5")).await;
    make(&app, &token, "Spanish", &["tres"], Some("claude-haiku-5-5")).await;
    let french = make(&app, &token, "French", &["un"], None).await;
    let old = create!(Card {
        deck_id: Card::find(french[0]).await.unwrap().unwrap().deck_id,
        user_id: user.id,
        front: "deux",
        back: "two"
    })
    .await
    .unwrap();

    let review = call(&app, &token, "review_decks", json!({})).await;

    let counts: Vec<(String, Value, u64)> = review["origins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|count| {
            (
                count["deck"].as_str().unwrap().to_owned(),
                count["made"]["model"].clone(),
                count["cards"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        counts,
        [
            ("French".to_owned(), json!(""), 1),
            ("French".to_owned(), Value::Null, 1),
            ("Spanish".to_owned(), json!("claude-haiku-5"), 2),
            ("Spanish".to_owned(), json!("claude-haiku-5-5"), 1),
        ]
    );
    assert_eq!(review["core_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(review["core_commit"], env!("LIQUIDSRS_COMMIT"));
    assert_eq!(
        review["upgrade_guide"].as_array().unwrap().len(),
        deck_review::upgrade_guide(None).len(),
        "a card older than stamps gets every section"
    );
    let card = review["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|card| card["id"] == old.id)
        .unwrap();
    assert_eq!(card["made"], Value::Null);
    assert_eq!(card["question"], "deux");
}

#[laravel::test]
async fn a_review_can_look_at_one_model_or_at_cards_with_none(app: Application) {
    let (user, token) = learner().await;
    let older = make(&app, &token, "Spanish", &["uno", "dos"], Some("claude-haiku-5")).await;
    let newer = make(&app, &token, "Spanish", &["tres"], Some("claude-haiku-5-5")).await;
    let none = make(&app, &token, "French", &["un"], None).await;
    let (_, other) = learner().await;
    make(&app, &other, "Spanish", &["uno"], Some("claude-haiku-5")).await;

    let only = |model: &str| json!({ "model": model });
    assert_eq!(
        ids(&call(&app, &token, "review_decks", only("Claude-Haiku-5")).await["cards"]),
        older
    );
    assert_eq!(
        ids(&call(&app, &token, "review_decks", only("claude-haiku-5-5")).await["cards"]),
        newer
    );
    assert_eq!(
        ids(&call(&app, &token, "review_decks", only("unknown")).await["cards"]),
        none
    );
    assert_eq!(
        ids(&call(&app, &token, "review_decks", json!({ "deck": "French" })).await["cards"]),
        none
    );

    let filter = MadeBy::parse("claude-haiku-5");
    let found = deck_review::cards(
        &user,
        Filter {
            made_by: Some(&filter),
            ..Filter::default()
        },
        0,
        100,
    )
    .await
    .unwrap();
    assert_eq!(
        found.iter().map(|card| card.id).collect::<Vec<_>>(),
        older,
        "the action pages can use"
    );

    let unknown_deck = try_call(&app, &token, "review_decks", json!({ "deck": "Italian" })).await;
    assert_eq!(unknown_deck["isError"], true);
}

#[laravel::test]
async fn a_review_finds_duplicates_leeches_and_long_cards(app: Application) {
    let (_, token) = learner().await;
    let spanish = make(
        &app,
        &token,
        "Spanish",
        &["Hola", "perro", "gato"],
        Some("claude-haiku-5"),
    )
    .await;
    let other_deck = make(&app, &token, "Review", &["  hola "], Some("claude-haiku-5-5")).await;
    let long_front = "x".repeat(deck_review::LONG_SIDE + 1);
    let long = make(&app, &token, "Spanish", &[&long_front], None).await;
    let cloze = call(
        &app,
        &token,
        "create_cards",
        json!({
            "deck": "Spanish",
            "cards": [{ "kind": "cloze", "front": "{{c1::Madrid}} is in {{c2::Spain}}" }],
        }),
    )
    .await;
    assert_eq!(cloze["created"], 2);
    let (_, other) = learner().await;
    make(&app, &other, "Spanish", &["perro"], None).await;

    let mut state = CardState::query()
        .filter(CardState::card_id.eq(spanish[1]))
        .first()
        .await
        .unwrap()
        .unwrap();
    update!(state {
        lapses: deck_review::LEECH_LAPSES
    })
    .await
    .unwrap();

    let findings = &call(&app, &token, "review_decks", json!({})).await["findings"];
    assert_eq!(
        findings["duplicates"],
        json!([[spanish[0], other_deck[0]]]),
        "across decks, ignoring case and spaces"
    );
    assert_eq!(findings["leeches"], json!([spanish[1]]));
    assert_eq!(findings["long"], json!(long));

    let newer_only = &call(&app, &token, "review_decks", json!({ "model": "claude-haiku-5-5" })).await["findings"];
    assert_eq!(
        newer_only["duplicates"],
        json!([[spanish[0], other_deck[0]]]),
        "a group shows whole"
    );
    assert_eq!(newer_only["leeches"], json!([]));
}

/// Paging with `next_after` gives every card once, whatever the page size.
#[laravel::test]
async fn pages_cover_every_card_once(app: Application) {
    for (cards, limit) in samples((0usize..12, 1u64..5)) {
        // Each case gets its own window of the MCP rate limit.
        app.travel(2.minutes());
        let (_, token) = learner().await;
        let mut made = Vec::new();
        for index in 0..cards {
            made.extend(make(&app, &token, "Spanish", &[&format!("card {index}")], None).await);
        }

        let mut seen = Vec::new();
        let mut page = call(&app, &token, "review_decks", json!({ "limit": limit })).await;
        loop {
            seen.extend(ids(&page["cards"]));
            let Some(after) = page["next_after"].as_u64() else {
                break;
            };
            page = call(&app, &token, "review_decks", json!({ "limit": limit, "after": after })).await;
            assert!(page.get("findings").is_none(), "later pages carry only cards");
        }

        assert_eq!(seen, made, "{cards} cards, {limit} per page");
    }
}

#[derive(Clone, Debug)]
struct Made {
    deck: u8,
    model: Option<u8>,
}

fn model(model: Option<u8>) -> String {
    model.map(|model| format!("model-{model}")).unwrap_or_default()
}

/// Random learners make cards in random decks with random models. The counts by deck and stamp,
/// and every model filter, agree with a plain tally of what was made, and never show another
/// learner's cards.
#[laravel::test]
async fn counts_and_filters_agree_with_what_was_made(app: Application) {
    let made = prop::collection::vec(
        (0u8..3, prop::option::of(0u8..3)).prop_map(|(deck, model)| Made { deck, model }),
        0..10,
    );

    for (mine, theirs) in samples((made.clone(), made)) {
        app.travel(2.minutes());
        let (user, token) = learner().await;
        let (_, other) = learner().await;
        let mut tally: BTreeMap<(String, String), u64> = BTreeMap::new();
        let mut by_model: BTreeMap<String, BTreeSet<u64>> = BTreeMap::new();

        for (index, card) in mine.iter().enumerate() {
            let deck = format!("Deck {}", card.deck);
            let name = model(card.model);
            let ids = make(
                &app,
                &token,
                &deck,
                &[&format!("mine {index}")],
                card.model.map(|_| name.as_str()),
            )
            .await;
            *tally.entry((deck, name.clone())).or_default() += 1;
            by_model.entry(name).or_default().extend(ids);
        }
        for (index, card) in theirs.iter().enumerate() {
            let name = model(card.model);
            make(
                &app,
                &other,
                &format!("Deck {}", card.deck),
                &[&format!("theirs {index}")],
                card.model.map(|_| name.as_str()),
            )
            .await;
        }

        let counts = deck_review::origins(&user, Filter::default()).await.unwrap();
        let counted: BTreeMap<(String, String), u64> = counts
            .iter()
            .map(|count| {
                (
                    (count.deck.clone(), count.made.as_ref().unwrap().model.clone()),
                    count.cards,
                )
            })
            .collect();
        assert_eq!(counted, tally, "{mine:?}");

        for (name, expected) in &by_model {
            let filter = MadeBy::parse(if name.is_empty() { "unknown" } else { name });
            let found: BTreeSet<u64> = deck_review::cards(
                &user,
                Filter {
                    made_by: Some(&filter),
                    ..Filter::default()
                },
                0,
                100,
            )
            .await
            .unwrap()
            .into_iter()
            .map(|card| card.id)
            .collect();
            assert_eq!(&found, expected, "{name}: {mine:?}");
        }
    }
}

#[laravel::test]
async fn a_review_needs_nothing_from_the_learner_to_start(_app: Application) {
    let user = User::factory().create().await.unwrap();

    assert!(deck_review::origins(&user, Filter::default()).await.unwrap().is_empty());
    assert!(
        deck_review::cards(&user, Filter::default(), 0, 10)
            .await
            .unwrap()
            .is_empty()
    );
    let findings = deck_review::findings(&user, Filter::default()).await.unwrap();
    assert!(findings.duplicates.is_empty() && findings.leeches.is_empty() && findings.long.is_empty());
    assert_eq!(
        deck_review::oldest_version(&[]).as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
}
