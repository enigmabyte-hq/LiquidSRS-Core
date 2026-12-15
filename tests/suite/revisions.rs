//! Cleaning up decks with revise_decks: every change keeps the schedule and history of the cards
//! it keeps, a call makes all of its changes or none, and moves reach the servers a learner syncs
//! with.

use std::collections::{BTreeMap, BTreeSet};

use app::actions::reviews;
use app::actions::{archives, deck_review};
use app::models::{Card, CardSource, CardState, Deck, DeletedRecord, Origin, Review, User};
use app::support::scheduling::Grade;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use proptest::prelude::*;
use serde_json::Value;

use crate::common::{call, learner, refused, samples, try_call};

async fn make(app: &Application, token: &str, deck: &str, fronts: &[&str]) -> Vec<u64> {
    let cards: Vec<Value> = fronts
        .iter()
        .map(|front| json!({ "front": front, "back": "answer" }))
        .collect();

    call(app, token, "create_cards", json!({ "deck": deck, "cards": cards })).await["card_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_u64().unwrap())
        .collect()
}

async fn revise(app: &Application, token: &str, changes: Value) -> Value {
    try_call(
        app,
        token,
        "revise_decks",
        json!({ "changes": changes, "model": "claude-opus-5-5" }),
    )
    .await
}

/// Reps, lapses, stability and how many reviews a card has.
type Schedule = (i32, i32, Option<f64>, u64);

/// What a card's schedule and history look like, to compare before and after a change.
async fn schedule(card_id: u64) -> Schedule {
    let state = CardState::query()
        .filter(CardState::card_id.eq(card_id))
        .first()
        .await
        .unwrap()
        .unwrap();
    let reviews = Review::query()
        .filter(Review::card_id.eq(card_id))
        .count()
        .await
        .unwrap();

    (state.reps, state.lapses, state.stability, reviews)
}

async fn deck_of(card_id: u64) -> String {
    let card = Card::find(card_id).await.unwrap().unwrap();
    Deck::find(card.deck_id).await.unwrap().unwrap().name
}

async fn studied(user: &User, app: &Application, card_ids: &[u64]) {
    for id in card_ids {
        reviews::record(user, *id, Grade::Good, CardSource::Mcp).await.unwrap();
    }
    app.travel(1.minute());
}

#[laravel::test]
async fn an_edit_keeps_the_schedule_and_stamps_the_card(app: Application) {
    let (user, token) = learner().await;
    let ids = make(&app, &token, "Spanish", &["hola"]).await;
    studied(&user, &app, &ids).await;
    let before = schedule(ids[0]).await;

    let result = revise(
        &app,
        &token,
        json!([{ "action": "edit", "card_id": ids[0], "front": "¡Hola!", "back": "hello" }]),
    )
    .await;

    assert!(!refused(&result), "{result}");
    assert_eq!(result["structuredContent"]["edited"], 1);
    assert_eq!(schedule(ids[0]).await, before);
    let card = Card::find(ids[0]).await.unwrap().unwrap();
    assert_eq!((card.front.as_str(), card.back.as_str()), ("¡Hola!", "hello"));
    let made = Origin::find(card.origin_id.unwrap()).await.unwrap().unwrap();
    assert_eq!(made.model, "claude-opus-5-5");
}

#[laravel::test]
async fn an_edit_keeps_the_side_it_leaves_out(app: Application) {
    let (_, token) = learner().await;
    let ids = make(&app, &token, "Spanish", &["hola", "adios"]).await;
    let sides = async |id: u64| {
        let card = Card::find(id).await.unwrap().unwrap();
        (card.front, card.back)
    };

    let result = revise(
        &app,
        &token,
        json!([
            { "action": "edit", "card_id": ids[0], "front": "¡Hola!" },
            { "action": "edit", "card_id": ids[1], "back": "goodbye" },
        ]),
    )
    .await;

    assert_eq!(result["structuredContent"]["edited"], 2, "{result}");
    assert_eq!(sides(ids[0]).await, ("¡Hola!".to_owned(), "answer".to_owned()));
    assert_eq!(sides(ids[1]).await, ("adios".to_owned(), "goodbye".to_owned()));

    let emptied = revise(
        &app,
        &token,
        json!([{ "action": "edit", "card_id": ids[0], "back": "" }]),
    )
    .await;
    assert!(!refused(&emptied), "{emptied}");
    assert_eq!(sides(ids[0]).await, ("¡Hola!".to_owned(), String::new()));

    let nothing = revise(&app, &token, json!([{ "action": "edit", "card_id": ids[1] }])).await;
    assert!(refused(&nothing), "{nothing}");
}

#[laravel::test]
async fn keeping_cards_marks_them_reviewed_without_changing_them(app: Application) {
    let (user, token) = learner().await;
    let ids = make(&app, &token, "Spanish", &["uno", "dos"]).await;
    let before = Card::find(ids[0]).await.unwrap().unwrap();
    app.travel(1.minute());

    let result = revise(&app, &token, json!([{ "action": "keep", "card_ids": [ids[0]] }])).await;
    assert_eq!(result["structuredContent"]["kept"], 1);

    let review = call(&app, &token, "review_decks", json!({})).await;
    let cards = review["cards"].as_array().unwrap();
    assert_eq!(cards[0]["reviewed"]["model"], "claude-opus-5-5");
    assert!(cards[0]["reviewed_at"].is_string());
    assert!(cards[1].get("reviewed").is_none());
    let after = Card::find(ids[0]).await.unwrap().unwrap();
    assert_eq!(
        after.updated_at, before.updated_at,
        "a kept card isn't sent on as changed"
    );
    let kept = deck_review::card(&user, ids[0]).await.unwrap().unwrap();
    assert_eq!(kept.reviewed.unwrap().model, "claude-opus-5-5");
    assert!(
        deck_review::card(&user, ids[1])
            .await
            .unwrap()
            .unwrap()
            .reviewed
            .is_none()
    );
    let (other, _) = learner().await;
    assert!(deck_review::card(&other, ids[0]).await.unwrap().is_none());
}

#[laravel::test]
async fn moving_renaming_and_merging_keep_every_schedule(app: Application) {
    let (user, token) = learner().await;
    let spanish = make(&app, &token, "Spanish", &["uno", "dos"]).await;
    let extra = make(&app, &token, "Spanish 2", &["tres"]).await;
    studied(&user, &app, &[spanish[0], extra[0]]).await;
    let before = [
        schedule(spanish[0]).await,
        schedule(spanish[1]).await,
        schedule(extra[0]).await,
    ];

    let result = revise(
        &app,
        &token,
        json!([
            { "action": "move", "card_ids": [spanish[1]], "deck": "Numbers" },
            { "action": "merge_decks", "deck": "Spanish 2", "into": "Spanish" },
            { "action": "rename_deck", "deck": "Spanish", "name": "Español" },
        ]),
    )
    .await;

    assert_eq!(
        result["structuredContent"],
        json!({
            "edited": 0, "moved": 2, "deleted": 0, "kept": 0, "renamed": 1, "merged": 1,
            "decks_created": 0, "decks_deleted": 0,
        })
    );
    assert_eq!(deck_of(spanish[0]).await, "Español");
    assert_eq!(deck_of(spanish[1]).await, "Numbers");
    assert_eq!(deck_of(extra[0]).await, "Español");
    let after = [
        schedule(spanish[0]).await,
        schedule(spanish[1]).await,
        schedule(extra[0]).await,
    ];
    assert_eq!(after, before);
    let names: Vec<String> = Deck::query()
        .filter(Deck::user_id.eq(user.id))
        .order_by(Deck::name)
        .get()
        .await
        .unwrap()
        .into_iter()
        .map(|deck| deck.name)
        .collect();
    assert_eq!(names, ["Español", "Numbers"]);
    assert_eq!(
        DeletedRecord::query()
            .filter(DeletedRecord::user_id.eq(user.id))
            .count()
            .await
            .unwrap(),
        1,
        "the merged deck"
    );
}

#[laravel::test]
async fn a_deck_can_be_made_described_and_deleted_with_its_cards(app: Application) {
    let (user, token) = learner().await;
    let (other, other_token) = learner().await;
    let kept = make(&app, &token, "Spanish", &["uno"]).await;
    let gone = make(&app, &token, "Getting started", &["one", "two", "three"]).await;
    let theirs = make(&app, &other_token, "Getting started", &["one"]).await;
    studied(&user, &app, &gone).await;

    let result = revise(
        &app,
        &token,
        json!([
            { "action": "create_deck", "deck": "Verbs", "description": "Irregular ones first" },
            { "action": "rename_deck", "deck": "Spanish", "description": "From the course" },
            { "action": "delete_deck", "deck": "Getting started" },
        ]),
    )
    .await;

    assert_eq!(
        result["structuredContent"],
        json!({
            "edited": 0, "moved": 0, "deleted": 3, "kept": 0, "renamed": 1, "merged": 0,
            "decks_created": 1, "decks_deleted": 1,
        })
    );
    let decks: BTreeMap<String, Option<String>> = Deck::query()
        .filter(Deck::user_id.eq(user.id))
        .get()
        .await
        .unwrap()
        .into_iter()
        .map(|deck| (deck.name, deck.description))
        .collect();
    assert_eq!(
        decks,
        BTreeMap::from([
            ("Spanish".to_owned(), Some("From the course".to_owned())),
            ("Verbs".to_owned(), Some("Irregular ones first".to_owned())),
        ])
    );
    for id in &gone {
        assert!(Card::find(*id).await.unwrap().is_none());
        assert_eq!(
            Review::query().filter(Review::card_id.eq(*id)).count().await.unwrap(),
            0
        );
    }
    assert!(Card::find(kept[0]).await.unwrap().is_some());
    assert!(Card::find(theirs[0]).await.unwrap().is_some());
    assert!(deck_named(&other, "Getting started").await);
    assert_eq!(
        DeletedRecord::query()
            .filter(DeletedRecord::user_id.eq(user.id))
            .count()
            .await
            .unwrap(),
        4,
        "the deck and its three cards"
    );
}

#[laravel::test]
async fn a_deleted_deck_is_deleted_on_a_server_the_learner_syncs_with(app: Application) {
    let (from, token) = learner().await;
    let to = User::factory().create().await.unwrap();
    make(&app, &token, "Spanish", &["uno"]).await;
    make(&app, &token, "Getting started", &["one", "two"]).await;
    archives::import(&to, &archives::export(&from).await.unwrap())
        .await
        .unwrap();
    app.travel(1.minute());

    let result = revise(
        &app,
        &token,
        json!([{ "action": "delete_deck", "deck": "Getting started" }]),
    )
    .await;
    assert!(!refused(&result), "{result}");
    app.travel(1.minute());
    archives::import(&to, &archives::export(&from).await.unwrap())
        .await
        .unwrap();

    assert!(!deck_named(&to, "Getting started").await);
    assert!(deck_named(&to, "Spanish").await);
    assert_eq!(Card::query().filter(Card::user_id.eq(to.id)).count().await.unwrap(), 1);
}

#[laravel::test]
async fn deck_changes_that_cant_be_made_are_refused(app: Application) {
    let (_, token) = learner().await;
    make(&app, &token, "Spanish", &["uno"]).await;

    for (changes, says) in [
        (json!([{ "action": "create_deck", "deck": "Spanish" }]), "already"),
        (json!([{ "action": "create_deck", "deck": " " }]), "name a deck"),
        (json!([{ "action": "delete_deck", "deck": "Italian" }]), "no deck"),
        (
            json!([{ "action": "rename_deck", "deck": "Spanish" }]),
            "new name or a description",
        ),
        (
            json!([{ "action": "create_deck", "deck": "Verbs", "description": "x".repeat(1_001) }]),
            "description",
        ),
        (
            json!([{ "action": "delete_deck", "deck": "Spanish" }, { "action": "delete_deck", "deck": "Spanish" }]),
            "Change 2",
        ),
    ] {
        let result = revise(&app, &token, changes.clone()).await;
        assert!(refused(&result), "{changes}");
        assert!(
            result["content"][0]["text"].as_str().unwrap().contains(says),
            "{changes}: {result}"
        );
    }

    assert_eq!(Deck::query().filter(Deck::name.eq("Verbs")).count().await.unwrap(), 0);
    assert_eq!(Deck::query().filter(Deck::name.eq("Spanish")).count().await.unwrap(), 1);
}

#[laravel::test]
async fn a_call_with_a_change_that_cant_be_made_changes_nothing(app: Application) {
    let (_, token) = learner().await;
    let (_, other) = learner().await;
    let mine = make(&app, &token, "Spanish", &["uno", "dos"]).await;
    let theirs = make(&app, &other, "French", &["un"]).await;
    make(&app, &token, "French", &["un"]).await;

    for (changes, says) in [
        (
            json!([{ "action": "delete", "card_ids": [mine[0]] }, { "action": "delete", "card_ids": [theirs[0]] }]),
            "Change 2",
        ),
        (
            json!([{ "action": "edit", "card_id": theirs[0], "front": "x" }]),
            "Change 1",
        ),
        (
            json!([{ "action": "delete", "card_ids": [mine[0]] }, { "action": "rename_deck", "deck": "Spanish", "name": "French" }]),
            "already",
        ),
        (
            json!([{ "action": "merge_decks", "deck": "Italian", "into": "Spanish" }]),
            "no deck",
        ),
        (
            json!([{ "action": "merge_decks", "deck": "Spanish", "into": " Spanish " }]),
            "different",
        ),
        (json!([{ "action": "keep", "card_ids": [] }]), "between 1"),
        (
            json!([{ "action": "edit", "card_id": mine[1], "front": "  " }]),
            "front",
        ),
        (json!([]), "between 1"),
    ] {
        let result = revise(&app, &token, changes.clone()).await;
        assert!(refused(&result), "{changes}");
        assert!(
            result["content"][0]["text"].as_str().unwrap().contains(says),
            "{changes}: {result}"
        );
    }

    for id in mine.iter().chain(&theirs) {
        assert!(Card::find(*id).await.unwrap().is_some());
    }
    assert_eq!(deck_of(mine[0]).await, "Spanish");
}

/// A call takes up to 100 changes, and a change up to 100 cards.
#[laravel::test]
async fn a_call_takes_up_to_a_hundred_changes_of_a_hundred_cards(app: Application) {
    let (_, token) = learner().await;
    let fronts: Vec<String> = (0..100).map(|index| format!("card {index}")).collect();
    let fronts: Vec<&str> = fronts.iter().map(String::as_str).collect();
    let cards = make(&app, &token, "Spanish", &fronts).await;
    let keep = |card_ids: &[u64]| json!({ "action": "keep", "card_ids": card_ids });

    let hundred_cards = revise(&app, &token, json!([keep(&cards)])).await;
    assert!(!refused(&hundred_cards), "{hundred_cards}");
    let mut too_many_cards = cards.clone();
    too_many_cards.push(cards[0]);
    let refusal = revise(&app, &token, json!([keep(&too_many_cards)])).await;
    assert!(refused(&refusal), "{refusal}");

    let hundred_changes: Vec<Value> = cards.iter().map(|card| keep(&[*card])).collect();
    let accepted = revise(&app, &token, json!(hundred_changes)).await;
    assert!(!refused(&accepted), "{accepted}");
    let mut too_many_changes = hundred_changes.clone();
    too_many_changes.push(keep(&[cards[0]]));
    let refusal = revise(&app, &token, json!(too_many_changes)).await;
    assert!(refused(&refusal), "{refusal}");
    assert!(
        refusal["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("between 1 and 100"),
        "{refusal}"
    );
}

/// A learner moves and merges cards on one server and syncs by archive with another that has the
/// old layout. The other server ends with the same decks and schedules.
#[laravel::test]
async fn moves_and_merges_reach_a_server_with_the_old_layout(app: Application) {
    let (from, token) = learner().await;
    let to = User::factory().create().await.unwrap();
    let spanish = make(&app, &token, "Spanish", &["uno", "dos"]).await;
    let extra = make(&app, &token, "Extra", &["tres"]).await;
    studied(&from, &app, &[spanish[0], extra[0]]).await;
    archives::import(&to, &archives::export(&from).await.unwrap())
        .await
        .unwrap();
    app.travel(1.minute());

    let result = revise(
        &app,
        &token,
        json!([
            { "action": "move", "card_ids": [spanish[1]], "deck": "Numbers" },
            { "action": "merge_decks", "deck": "Extra", "into": "Spanish" },
        ]),
    )
    .await;
    assert!(!refused(&result), "{result}");
    app.travel(1.minute());
    archives::import(&to, &archives::export(&from).await.unwrap())
        .await
        .unwrap();

    let layout = async |user: &User| {
        let decks: BTreeMap<u64, String> = Deck::query()
            .filter(Deck::user_id.eq(user.id))
            .get()
            .await
            .unwrap()
            .into_iter()
            .map(|deck| (deck.id, deck.name))
            .collect();
        let mut cards: Vec<(String, String, Schedule)> = Vec::new();
        for card in Card::query().filter(Card::user_id.eq(user.id)).get().await.unwrap() {
            cards.push((
                decks[&card.deck_id].clone(),
                card.front.clone(),
                schedule(card.id).await,
            ));
        }
        cards.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        cards
    };
    let expected = layout(&from).await;
    let copied = layout(&to).await;
    assert_eq!(copied.len(), expected.len());
    for (copy, original) in copied.iter().zip(&expected) {
        assert_eq!(
            (&copy.0, &copy.1, copy.2.0, copy.2.3),
            (&original.0, &original.1, original.2.0, original.2.3)
        );
    }
}

#[derive(Clone, Debug)]
enum Step {
    Edit(usize),
    Move(Vec<usize>, u8),
    Delete(Vec<usize>),
    Keep(Vec<usize>),
    Merge(u8, u8),
    CreateDeck(u8),
    DeleteDeck(u8),
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let cards = prop::collection::vec(0usize..8, 1..3);
    let step = prop_oneof![
        (0usize..8).prop_map(Step::Edit),
        (cards.clone(), 0u8..3).prop_map(|(cards, deck)| Step::Move(cards, deck)),
        cards.clone().prop_map(Step::Delete),
        cards.prop_map(Step::Keep),
        (0u8..3, 0u8..3).prop_map(|(from, into)| Step::Merge(from, into)),
        (0u8..3).prop_map(Step::CreateDeck),
        (0u8..3).prop_map(Step::DeleteDeck),
    ];

    prop::collection::vec(step, 1..8)
}

/// Random edits, moves, deletes, keeps, merges and deck creates and deletes, each sent alone,
/// against a plain model of the learner's decks, which deck each card is in and what its front
/// says. Surviving cards keep their history.
#[laravel::test]
async fn changes_agree_with_a_model_of_the_decks(app: Application) {
    for steps in samples(steps()) {
        app.travel(2.minutes());
        let (user, token) = learner().await;
        let mut ids = make(&app, &token, "Deck 0", &["a", "b", "c"]).await;
        ids.extend(make(&app, &token, "Deck 1", &["d", "e"]).await);
        studied(&user, &app, &ids).await;
        let histories: BTreeMap<u64, u64> = {
            let mut histories = BTreeMap::new();
            for id in &ids {
                histories.insert(*id, schedule(*id).await.3);
            }
            histories
        };
        let mut model: BTreeMap<u64, (String, String)> = BTreeMap::new();
        for (index, id) in ids.iter().enumerate() {
            let deck = if index < 3 { "Deck 0" } else { "Deck 1" };
            model.insert(*id, (deck.to_owned(), ["a", "b", "c", "d", "e"][index].to_owned()));
        }
        let mut decks: BTreeSet<String> = BTreeSet::from(["Deck 0".to_owned(), "Deck 1".to_owned()]);

        for (index, step) in steps.iter().enumerate() {
            let pick = |cards: &[usize]| {
                cards
                    .iter()
                    .filter_map(|card| ids.get(*card).copied())
                    .collect::<Vec<u64>>()
            };
            let alive = |cards: &[u64]| cards.iter().all(|id| model.contains_key(id));

            let (changes, accepted) = match step {
                Step::Edit(card) => {
                    let Some(&id) = ids.get(*card) else { continue };
                    let front = format!("edited {index}");
                    let accepted = model.contains_key(&id);
                    if accepted {
                        model.get_mut(&id).unwrap().1 = front.clone();
                    }
                    (json!([{ "action": "edit", "card_id": id, "front": front }]), accepted)
                }
                Step::Move(cards, deck) => {
                    let chosen = pick(cards);
                    let deck = format!("Deck {deck}");
                    let accepted = !chosen.is_empty() && alive(&chosen);
                    if accepted {
                        for id in &chosen {
                            model.get_mut(id).unwrap().0 = deck.clone();
                        }
                        decks.insert(deck.clone());
                    }
                    (
                        json!([{ "action": "move", "card_ids": chosen, "deck": deck }]),
                        accepted,
                    )
                }
                Step::Delete(cards) | Step::Keep(cards) => {
                    let chosen = pick(cards);
                    let accepted = !chosen.is_empty() && alive(&chosen);
                    let action = if matches!(step, Step::Delete(_)) {
                        "delete"
                    } else {
                        "keep"
                    };
                    if accepted && action == "delete" {
                        for id in &chosen {
                            model.remove(id);
                        }
                    }
                    (json!([{ "action": action, "card_ids": chosen }]), accepted)
                }
                Step::Merge(from, into) => {
                    let (from, into) = (format!("Deck {from}"), format!("Deck {into}"));
                    let accepted = from != into && decks.contains(&from) && decks.contains(&into);
                    if accepted {
                        for (deck, _) in model.values_mut() {
                            if *deck == from {
                                *deck = into.clone();
                            }
                        }
                        decks.remove(&from);
                    }
                    (
                        json!([{ "action": "merge_decks", "deck": from, "into": into }]),
                        accepted,
                    )
                }
                Step::CreateDeck(deck) => {
                    let deck = format!("Deck {deck}");
                    let accepted = decks.insert(deck.clone());
                    (json!([{ "action": "create_deck", "deck": deck }]), accepted)
                }
                Step::DeleteDeck(deck) => {
                    let deck = format!("Deck {deck}");
                    let accepted = decks.remove(&deck);
                    model.retain(|_, (card_deck, _)| *card_deck != deck);
                    (json!([{ "action": "delete_deck", "deck": deck }]), accepted)
                }
            };

            let result = revise(&app, &token, changes.clone()).await;
            assert_eq!(!refused(&result), accepted, "{changes}: {result}\n{steps:?}");

            let mut actual: BTreeMap<u64, (String, String)> = BTreeMap::new();
            for card in Card::query().filter(Card::user_id.eq(user.id)).get().await.unwrap() {
                actual.insert(card.id, (deck_of(card.id).await, card.front.clone()));
            }
            assert_eq!(actual, model, "{steps:?}");
            let names: BTreeSet<String> = Deck::query()
                .filter(Deck::user_id.eq(user.id))
                .get()
                .await
                .unwrap()
                .into_iter()
                .map(|deck| deck.name)
                .collect();
            assert_eq!(names, decks, "{steps:?}");
        }

        for id in model.keys() {
            assert_eq!(schedule(*id).await.3, histories[id], "{steps:?}");
        }
    }
}

async fn deck_named(user: &User, name: &str) -> bool {
    Deck::query()
        .filter(Deck::user_id.eq(user.id) & Deck::name.eq(name))
        .exists()
        .await
        .unwrap()
}
