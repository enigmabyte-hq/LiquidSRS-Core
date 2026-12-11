//! Creating and deleting decks, cards and tokens through the actions, checked against a model of
//! what each of two learners should have after random sequences of steps.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use app::actions::cards::{self, NewCard};
use app::actions::{Limit, Refusal, decks, tokens};
use app::models::{ApiToken, Card, CardSource, CardState, Deck, User};
use app::support::names::Name;
use laravel::http::StatusCode;
use laravel::model::create;
use laravel::testing::prelude::*;
use proptest::prelude::*;

use common::samples;

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

fn note(front: &str) -> NewCard {
    NewCard {
        front: front.to_owned(),
        back: "back".to_owned(),
        ..NewCard::default()
    }
}

fn refused(error: &laravel::Error) -> bool {
    error.status() == StatusCode::UNPROCESSABLE_ENTITY && Refusal::of(error).is_some()
}

fn limit_reached(error: &laravel::Error) -> Option<Limit> {
    Refusal::of(error).and_then(Refusal::limit)
}

#[laravel::test]
async fn a_deck_is_created_with_its_description(_app: Application) {
    let user = User::factory().create().await.unwrap();

    let deck = decks::create(&user, &name(" Spanish "), Some("  Travel phrases  "))
        .await
        .unwrap();

    assert_eq!(deck.user_id, user.id);
    assert_eq!(deck.name, "Spanish");
    assert_eq!(deck.description.as_deref(), Some("Travel phrases"));

    let blank = decks::create(&user, &name("French"), Some("   ")).await.unwrap();
    assert_eq!(blank.description, None);
}

#[laravel::test]
async fn a_second_deck_of_the_same_name_is_refused(_app: Application) {
    let user = User::factory().create().await.unwrap();
    let other = User::factory().create().await.unwrap();

    decks::create(&user, &name("Spanish"), None).await.unwrap();

    let again = decks::create(&user, &name("Spanish"), None).await.unwrap_err();
    assert!(refused(&again), "{again}");
    assert_eq!(limit_reached(&again), None);
    assert_eq!(again.to_string(), "There is already a deck named \"Spanish\".");
    assert_eq!(Refusal::of(&again).unwrap().message(), again.to_string());
    assert_eq!(user.decks().count().await.unwrap(), 1);

    decks::create(&other, &name("Spanish"), None).await.unwrap();
}

#[laravel::test]
async fn a_description_has_a_longest_length(_app: Application) {
    let user = User::factory().create().await.unwrap();
    let longest: String = std::iter::repeat_n('語', decks::LONGEST_DESCRIPTION).collect();

    decks::create(&user, &name("Fits"), Some(&longest)).await.unwrap();

    let too_long = decks::create(&user, &name("Too long"), Some(&format!("{longest}語")))
        .await
        .unwrap_err();
    assert!(refused(&too_long), "{too_long}");
}

#[laravel::test]
async fn creating_a_deck_keeps_to_the_most_a_learner_may_have(_app: Application) {
    let user = User::factory().create().await.unwrap();

    for index in 0..decks::MOST_DECKS {
        create!(Deck {
            user: &user,
            name: format!("Deck {index}")
        })
        .await
        .unwrap();
    }

    let one_more = decks::create(&user, &name("One more"), None).await.unwrap_err();
    assert!(refused(&one_more), "{one_more}");
    assert_eq!(limit_reached(&one_more), Some(Limit::Decks));

    let found = decks::find_or_create(&user, &name("Deck 7")).await.unwrap();
    assert_eq!(found.name, "Deck 7");
    assert_eq!(user.decks().count().await.unwrap(), decks::MOST_DECKS);
}

#[laravel::test]
async fn a_learner_may_keep_up_to_a_hundred_tokens(_app: Application) {
    let user = User::factory().create().await.unwrap();

    for _ in 0..tokens::MOST_TOKENS {
        tokens::issue(&user, &name("Claude")).await.unwrap();
    }

    let one_more = tokens::issue(&user, &name("Claude")).await.unwrap_err();
    assert!(refused(&one_more), "{one_more}");
    assert_eq!(limit_reached(&one_more), Some(Limit::Tokens));

    let newest = tokens::list(&user).await.unwrap();
    assert_eq!(newest.len() as u64, tokens::MOST_TOKENS);
    assert!(newest.windows(2).all(|pair| pair[0].id > pair[1].id));

    assert!(tokens::revoke(&user, newest[0].id).await.unwrap());
    tokens::issue(&user, &name("Claude")).await.unwrap();
}

#[laravel::test]
async fn an_issued_token_is_stored_as_its_hash(_app: Application) {
    let user = User::factory().create().await.unwrap();

    let (token, plain_text) = tokens::issue(&user, &name(" Claude ")).await.unwrap();

    assert_eq!(token.name, "Claude");
    assert!(plain_text.starts_with(ApiToken::PREFIX));
    assert_eq!(token.token_hash, ApiToken::hash(&plain_text));
}

#[laravel::test]
async fn deleting_a_card_says_whether_the_learner_had_it(_app: Application) {
    let user = User::factory().create().await.unwrap();
    let other = User::factory().create().await.unwrap();
    let deck = decks::create(&user, &name("Spanish"), None).await.unwrap();
    let notes = cards::checked(vec![note("el gato")]).unwrap();
    let card = cards::create(&deck, notes, CardSource::Web).await.unwrap().remove(0);

    assert!(!cards::delete(&other, card.id).await.unwrap());
    assert!(Card::find(card.id).await.unwrap().is_some());

    assert!(cards::delete(&user, card.id).await.unwrap());
    assert!(Card::find(card.id).await.unwrap().is_none());

    assert!(!cards::delete(&user, card.id).await.unwrap());
}

#[laravel::test]
async fn search_finds_a_learners_own_cards_by_text(_app: Application) {
    let user = User::factory().create().await.unwrap();
    let other = User::factory().create().await.unwrap();
    let spanish = decks::create(&user, &name("Spanish"), None).await.unwrap();
    let french = decks::create(&user, &name("French"), None).await.unwrap();
    let theirs = decks::create(&other, &name("Spanish"), None).await.unwrap();

    let add = async |deck: &Deck, fronts: &[&str]| {
        let notes = cards::checked(fronts.iter().map(|front| note(front)).collect()).unwrap();
        cards::create(deck, notes, CardSource::Web).await.unwrap()
    };
    add(&spanish, &["el gato", "el perro", "100% seguro"]).await;
    add(&french, &["le chat", "el gato in French"]).await;
    add(&theirs, &["el gato"]).await;

    let fronts = |cards: Vec<Card>| cards.into_iter().map(|card| card.front).collect::<Vec<_>>();

    let everywhere = cards::search(&user, " gato ", None, 10).await.unwrap();
    assert_eq!(fronts(everywhere), ["el gato in French", "el gato"]);

    let in_deck = cards::search(&user, "gato", Some(&spanish), 10).await.unwrap();
    assert_eq!(fronts(in_deck), ["el gato"]);

    let by_back = cards::search(&user, "back", None, 2).await.unwrap();
    assert_eq!(by_back.len(), 2);

    // A wildcard is text to look for, not a pattern.
    let literal = cards::search(&user, "%", None, 10).await.unwrap();
    assert_eq!(fronts(literal), ["100% seguro"]);

    let none = cards::search(&user, "gato", None, 0).await.unwrap();
    assert_eq!(none.len(), 1, "a limit of zero is read as one");
    let capped = cards::search(&user, "back", None, 10_000).await.unwrap();
    assert_eq!(capped.len(), 5);
}

#[laravel::test]
async fn a_search_needs_text_of_a_bounded_length(_app: Application) {
    let user = User::factory().create().await.unwrap();
    let longest: String = std::iter::repeat_n('語', cards::LONGEST_SEARCH).collect();

    let empty = cards::search(&user, "   ", None, 10).await.unwrap_err();
    assert!(refused(&empty), "{empty}");

    cards::search(&user, &longest, None, 10).await.unwrap();

    let too_long = cards::search(&user, &format!("{longest}語"), None, 10)
        .await
        .unwrap_err();
    assert!(refused(&too_long), "{too_long}");
}

#[derive(Clone, Debug)]
enum Step {
    CreateDeck(usize),
    DeleteDeck(usize),
    AddCards(usize, usize),
    DeleteCard(usize),
    IssueToken,
    RevokeToken(usize),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => (0usize..4).prop_map(Step::CreateDeck),
        2 => (0usize..8).prop_map(Step::DeleteDeck),
        3 => (0usize..8, 1usize..4).prop_map(|(deck, cards)| Step::AddCards(deck, cards)),
        2 => (0usize..16).prop_map(Step::DeleteCard),
        1 => Just(Step::IssueToken),
        1 => (0usize..8).prop_map(Step::RevokeToken),
    ]
}

/// What one learner should have: each deck's cards by id, and their tokens.
#[derive(Default)]
struct Kept {
    decks: BTreeMap<u64, BTreeSet<u64>>,
    names: BTreeMap<String, u64>,
    tokens: BTreeSet<u64>,
}

/// The `pick`th of the ids, wrapping around, when there is one.
fn pick(ids: impl Iterator<Item = u64>, pick: usize) -> Option<u64> {
    let ids: Vec<u64> = ids.collect();

    ids.get(pick.checked_rem(ids.len())?).copied()
}

/// Whatever two learners create and delete, in any order, each keeps exactly what the model says,
/// a step aimed at the other learner's row changes nothing, and nothing is left behind a deleted
/// deck or card.
#[laravel::test]
async fn each_learner_keeps_what_they_made_and_did_not_delete(_app: Application) {
    let steps = prop::collection::vec((0usize..2, any::<bool>(), step()), 8..32);

    for (case, steps) in samples(steps).enumerate() {
        let learners = [
            User::factory().create().await.unwrap(),
            User::factory().create().await.unwrap(),
        ];
        let mut kept = [Kept::default(), Kept::default()];

        for (actor, aim_at_other, step) in steps.clone() {
            let user = &learners[actor];
            // The learner whose row the step names: usually the actor's own.
            let owner = if aim_at_other { 1 - actor } else { actor };
            let own = owner == actor;

            match step {
                Step::CreateDeck(number) => {
                    let name = format!("Deck {case} {number}");
                    let created = decks::create(user, &Name::new(&name).unwrap(), None).await;

                    let taken = kept[actor].names.contains_key(&name);

                    match created {
                        Ok(deck) => {
                            assert!(!taken, "{steps:?}");
                            kept[actor].names.insert(name, deck.id);
                            kept[actor].decks.insert(deck.id, BTreeSet::new());
                        }
                        Err(error) => assert!(taken && refused(&error), "{steps:?}"),
                    }
                }
                Step::DeleteDeck(which) => {
                    let Some(id) = pick(kept[owner].decks.keys().copied(), which) else {
                        continue;
                    };
                    let deleted = decks::delete(user, id).await.unwrap();

                    assert_eq!(deleted, own, "{steps:?}");
                    if own {
                        kept[actor].decks.remove(&id);
                        kept[actor].names.retain(|_, deck| *deck != id);
                    }
                }
                Step::AddCards(which, cards) => {
                    let Some(id) = pick(kept[actor].decks.keys().copied(), which) else {
                        continue;
                    };
                    let deck = Deck::find(id).await.unwrap().unwrap();
                    let notes =
                        cards::checked((0..cards).map(|card| note(&format!("front {card}"))).collect()).unwrap();
                    let created = cards::create(&deck, notes, CardSource::Web).await.unwrap();

                    kept[actor]
                        .decks
                        .entry(id)
                        .or_default()
                        .extend(created.iter().map(|card| card.id));
                }
                Step::DeleteCard(which) => {
                    let Some(id) = pick(kept[owner].decks.values().flatten().copied(), which) else {
                        continue;
                    };
                    let deleted = cards::delete(user, id).await.unwrap();

                    assert_eq!(deleted, own, "{steps:?}");
                    if own {
                        for cards in kept[actor].decks.values_mut() {
                            cards.remove(&id);
                        }
                    }
                }
                Step::IssueToken => {
                    let (token, _) = tokens::issue(user, &Name::new("Claude").unwrap()).await.unwrap();
                    kept[actor].tokens.insert(token.id);
                }
                Step::RevokeToken(which) => {
                    let Some(id) = pick(kept[owner].tokens.iter().copied(), which) else {
                        continue;
                    };
                    let revoked = tokens::revoke(user, id).await.unwrap();

                    assert_eq!(revoked, own, "{steps:?}");
                    if own {
                        kept[actor].tokens.remove(&id);
                    }
                }
            }
        }

        for (user, kept) in learners.iter().zip(&kept) {
            let decks: BTreeSet<u64> = user.decks().pluck(Deck::id).await.unwrap().into_iter().collect();
            assert_eq!(decks, kept.decks.keys().copied().collect(), "{steps:?}");

            let cards: BTreeSet<u64> = Card::query()
                .filter(Card::user_id.eq(user.id))
                .pluck(Card::id)
                .await
                .unwrap()
                .into_iter()
                .collect();
            let expected: BTreeSet<u64> = kept.decks.values().flatten().copied().collect();
            assert_eq!(cards, expected, "{steps:?}");

            for (deck, cards) in &kept.decks {
                let in_deck = Card::query().filter(Card::deck_id.eq(*deck)).count().await.unwrap();
                assert_eq!(in_deck, cards.len() as u64, "{steps:?}");
            }

            let states: BTreeSet<u64> = CardState::query()
                .filter(CardState::user_id.eq(user.id))
                .pluck(CardState::card_id)
                .await
                .unwrap()
                .into_iter()
                .collect();
            assert_eq!(states, expected, "{steps:?}");

            let tokens: BTreeSet<u64> = tokens::list(user)
                .await
                .unwrap()
                .into_iter()
                .map(|token| token.id)
                .collect();
            assert_eq!(tokens, kept.tokens, "{steps:?}");
        }
    }
}

/// An error that isn't a refusal, such as a row that doesn't exist, has none behind it.
#[laravel::test]
async fn an_error_that_is_not_a_refusal_has_none(_app: Application) {
    let missing = Deck::find_or_fail(u64::from(u32::MAX)).await.unwrap_err();

    assert!(Refusal::of(&missing).is_none());
}
