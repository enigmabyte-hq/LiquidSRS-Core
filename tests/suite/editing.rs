//! Editing cards and decks. Random edits are checked against the rules as written, and an edit
//! never touches a card's kind or schedule.

use app::actions::cards::{self, CardEdit, LONGEST_HTML, LONGEST_TEXT, NewCard};
use app::actions::{Limit, Refusal, decks};
use app::models::{Card, CardKind, CardSource, CardState, User};
use app::support::names::Name;
use laravel::db;
use laravel::testing::prelude::*;
use proptest::prelude::*;

use crate::common::samples;

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

fn side() -> impl Strategy<Value = String> {
    prop_oneof![
        4 => "[a-z ]{1,8}",
        1 => Just(String::new()),
        1 => Just("  ".to_owned()),
        1 => Just("{{c1::uno}} {{c2::dos}}".to_owned()),
        1 => Just("{{c2::dos}}".to_owned()),
        1 => Just("x".repeat(LONGEST_TEXT + 1)),
    ]
}

fn edit() -> impl Strategy<Value = (usize, CardEdit)> {
    (
        0usize..6,
        side(),
        side(),
        prop::option::of(prop_oneof![Just(String::new()), Just("<b>hi</b>".to_owned())]),
    )
        .prop_map(|(card, front, back, html)| (card, CardEdit { front, back, html }))
}

/// The rules for an edit, as the action describes them.
fn acceptable(card: &Card, edit: &CardEdit) -> bool {
    let front = edit.front.trim();
    let back = edit.back.trim();
    let html = edit.html.as_deref().is_some_and(|html| !html.trim().is_empty());

    !front.is_empty()
        && front.chars().count() <= LONGEST_TEXT
        && back.chars().count() <= LONGEST_TEXT
        && match card.kind {
            CardKind::Reverse => !back.is_empty() && !html,
            CardKind::Cloze => front.contains(&format!("{{{{c{}::", card.cloze_index.unwrap())) && !html,
            CardKind::Custom => html,
            CardKind::Basic => !html,
        }
}

async fn made_cards(user: &User) -> Vec<Card> {
    let deck = decks::find_or_create(user, &name("Deck")).await.unwrap();
    let notes = vec![
        NewCard {
            front: "hola".to_owned(),
            back: "hello".to_owned(),
            ..NewCard::default()
        },
        NewCard {
            kind: CardKind::Reverse,
            front: "perro".to_owned(),
            back: "dog".to_owned(),
            ..NewCard::default()
        },
        NewCard {
            kind: CardKind::Cloze,
            front: "{{c1::uno}} {{c2::dos}}".to_owned(),
            ..NewCard::default()
        },
        NewCard {
            kind: CardKind::Custom,
            front: "Shape".to_owned(),
            back: "circle".to_owned(),
            html: Some("<svg></svg>".to_owned()),
        },
    ];
    let mut made = cards::create(&deck, cards::checked(notes).unwrap(), CardSource::Web)
        .await
        .unwrap();
    made.sort_by_key(|card| card.id);
    made
}

/// Random edits of a basic, both reverse sides, two cloze deletions and a custom card are
/// accepted exactly when they follow the rules, and change only the sides.
#[laravel::test]
async fn cards_take_edits_that_follow_the_rules(app: Application) {
    let _ = &app;

    for edits in samples(prop::collection::vec(edit(), 1..8)) {
        let user = User::factory().create().await.unwrap();
        let mut cards = made_cards(&user).await;
        assert_eq!(cards.len(), 6);

        for (index, edit) in &edits {
            let before = cards[*index].clone();
            let state = CardState::query()
                .filter(CardState::card_id.eq(before.id))
                .first()
                .await
                .unwrap()
                .unwrap();
            let expected = acceptable(&before, edit);

            let result = cards::update(&user, before.id, edit).await;
            let after = Card::find(before.id).await.unwrap().unwrap();

            if expected {
                let returned = result.unwrap().unwrap();
                assert_eq!(after.front, edit.front.trim());
                assert_eq!(after.back, edit.back.trim());
                assert_eq!(returned.front, after.front);
                assert_eq!(after.html.is_some(), before.kind == CardKind::Custom);
            } else {
                let error = result.unwrap_err();
                assert!(Refusal::of(&error).is_some(), "{edit:?}: {error}");
                assert_eq!(
                    (&after.front, &after.back, &after.html),
                    (&before.front, &before.back, &before.html)
                );
            }

            let state_after = CardState::query()
                .filter(CardState::card_id.eq(before.id))
                .first()
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                (after.kind, after.cloze_index, after.uid),
                (before.kind, before.cloze_index, before.uid)
            );
            assert_eq!((state_after.due_at, state_after.reps), (state.due_at, state.reps));

            cards[*index] = after;
        }
    }
}

#[laravel::test]
async fn another_learners_card_or_deck_is_not_found(app: Application) {
    let _ = &app;
    let owner = User::factory().create().await.unwrap();
    let other = User::factory().create().await.unwrap();
    let card = made_cards(&owner).await.remove(0);
    let edit = CardEdit {
        front: "changed".to_owned(),
        ..CardEdit::default()
    };

    assert!(cards::update(&other, card.id, &edit).await.unwrap().is_none());
    assert!(
        decks::update(&other, card.deck_id, &name("Mine"), None)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(Card::find(card.id).await.unwrap().unwrap().front, "hola");
}

#[laravel::test]
async fn a_card_moves_only_between_its_learners_decks_and_keeps_its_schedule(app: Application) {
    let _ = &app;
    let owner = User::factory().create().await.unwrap();
    let other = User::factory().create().await.unwrap();
    let card = made_cards(&owner).await.remove(0);
    let verbs = decks::create(&owner, &name("Verbs"), None).await.unwrap();
    let theirs = decks::create(&other, &name("Theirs"), None).await.unwrap();
    let before = CardState::query()
        .filter(CardState::card_id.eq(card.id))
        .first()
        .await
        .unwrap()
        .unwrap();

    assert!(!cards::move_to(&owner, card.id, theirs.id).await.unwrap());
    assert!(!cards::move_to(&other, card.id, theirs.id).await.unwrap());
    assert_eq!(Card::find(card.id).await.unwrap().unwrap().deck_id, card.deck_id);

    assert!(cards::move_to(&owner, card.id, verbs.id).await.unwrap());
    let moved = Card::find(card.id).await.unwrap().unwrap();
    assert_eq!(moved.deck_id, verbs.id);
    let after = CardState::query()
        .filter(CardState::card_id.eq(card.id))
        .first()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (after.due_at, after.reps, after.stability),
        (before.due_at, before.reps, before.stability)
    );
}

fn app_with_few_bytes() -> Application {
    app::testing::configure()
        .with_envs([("MOST_CARD_BYTES_PER_LEARNER", "20")])
        .create()
}

#[laravel::test(app = app_with_few_bytes)]
async fn an_edit_that_grows_a_card_fits_the_byte_limit(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let deck = decks::find_or_create(&user, &name("Deck")).await.unwrap();
    let notes = vec![NewCard {
        front: "abcdef".to_owned(),
        back: "ghijkl".to_owned(),
        ..NewCard::default()
    }];
    let card = cards::create(&deck, cards::checked(notes).unwrap(), CardSource::Web)
        .await
        .unwrap()
        .remove(0);
    let edit = |front: &str| CardEdit {
        front: front.to_owned(),
        back: "ghijkl".to_owned(),
        html: None,
    };

    let error = cards::update(&user, card.id, &edit("abcdefghijklmnop"))
        .await
        .unwrap_err();
    assert_eq!(Refusal::of(&error).and_then(Refusal::limit), Some(Limit::CardBytes));

    cards::update(&user, card.id, &edit("abcdefghijklmn"))
        .await
        .unwrap()
        .unwrap();
    cards::update(&user, card.id, &edit("ab")).await.unwrap().unwrap();
}

#[laravel::test]
async fn a_deck_can_be_renamed_to_a_name_no_other_deck_has(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let spanish = decks::find_or_create(&user, &name("Spanish")).await.unwrap();
    decks::find_or_create(&user, &name("French")).await.unwrap();

    let renamed = decks::update(&user, spanish.id, &name("Español"), Some("  Words  "))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (renamed.name.as_str(), renamed.description.as_deref()),
        ("Español", Some("Words"))
    );

    let same = decks::update(&user, spanish.id, &name("Español"), None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(same.description, None);

    let error = decks::update(&user, spanish.id, &name("French"), None)
        .await
        .unwrap_err();
    assert!(Refusal::of(&error).is_some());

    let error = decks::update(&user, spanish.id, &name("Long"), Some(&"x".repeat(1_001)))
        .await
        .unwrap_err();
    assert!(Refusal::of(&error).is_some());
    assert_eq!(
        decks::find(&user, &name("Español")).await.unwrap().unwrap().id,
        spanish.id
    );
}

/// Sides up to the longest text and HTML up to the most bytes are taken, and one more is not.
#[laravel::test]
async fn an_edit_may_go_up_to_each_length_and_no_further(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let cards = made_cards(&user).await;
    let basic = &cards[0];
    let custom = cards.iter().find(|card| card.kind == CardKind::Custom).unwrap();
    let edit = |front: usize, back: usize, html: Option<usize>| CardEdit {
        front: "f".repeat(front),
        back: "b".repeat(back),
        html: html.map(|bytes| "h".repeat(bytes)),
    };

    for (card, most, more) in [
        (basic, edit(LONGEST_TEXT, 1, None), edit(LONGEST_TEXT + 1, 1, None)),
        (basic, edit(1, LONGEST_TEXT, None), edit(1, LONGEST_TEXT + 1, None)),
        (
            custom,
            edit(1, 1, Some(LONGEST_HTML)),
            edit(1, 1, Some(LONGEST_HTML + 1)),
        ),
    ] {
        assert_eq!(cards::check_edit(card, &most), Ok(()), "{most:?}");
        assert!(cards::check_edit(card, &more).is_err(), "{more:?}");
    }

    for cloze in cards.iter().filter(|card| card.kind == CardKind::Cloze) {
        let index = cloze.cloze_index.unwrap();
        let keeps = CardEdit {
            front: format!("{{{{c{index}::tres}}}} y más"),
            ..CardEdit::default()
        };
        let drops = CardEdit {
            front: format!("{{{{c{}::tres}}}}", index + 1),
            ..CardEdit::default()
        };
        assert_eq!(cards::check_edit(cloze, &keeps), Ok(()), "{keeps:?}");
        assert!(cards::check_edit(cloze, &drops).is_err(), "{drops:?}");
    }

    let saved = cards::update(&user, custom.id, &edit(3, 3, Some(12)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.html.as_deref(), Some("hhhhhhhhhhhh"));
    assert_eq!(Card::find(custom.id).await.unwrap().unwrap().html, saved.html);
}

/// A learner already past the byte limit, as after the limit was lowered, may still make an edit
/// that doesn't grow a card.
#[laravel::test(app = app_with_few_bytes)]
async fn an_edit_that_doesnt_grow_a_card_is_taken_past_the_byte_limit(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let deck = decks::find_or_create(&user, &name("Deck")).await.unwrap();
    let notes = vec![NewCard {
        front: "abc".to_owned(),
        back: "def".to_owned(),
        ..NewCard::default()
    }];
    let card = cards::create(&deck, cards::checked(notes).unwrap(), CardSource::Web)
        .await
        .unwrap()
        .remove(0);
    let id = card.id;
    db::query!("UPDATE cards SET back = repeat('x', 40) WHERE id = {id}")
        .statement()
        .await
        .unwrap();

    let same_size = CardEdit {
        front: "xyz".to_owned(),
        back: "y".repeat(40),
        html: None,
    };
    cards::update(&user, id, &same_size).await.unwrap().unwrap();
}

/// Both cards of a reverse note are studied from the back too, so an edit keeps a back. A basic
/// card may lose its back.
#[laravel::test]
async fn a_reverse_card_keeps_a_back(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let cards = made_cards(&user).await;
    let blank = |back: &str| CardEdit {
        front: "front".to_owned(),
        back: back.to_owned(),
        html: None,
    };

    for card in cards.iter().filter(|card| card.kind == CardKind::Reverse) {
        for back in ["", "  "] {
            let error = cards::update(&user, card.id, &blank(back)).await.unwrap_err();
            assert!(Refusal::of(&error).is_some_and(|refusal| refusal.message().contains("needs a back")));
        }
        assert!(cards::update(&user, card.id, &blank("b")).await.unwrap().is_some());
    }
    assert!(cards.iter().any(|card| card.kind == CardKind::Reverse));

    let basic = cards.iter().find(|card| card.kind == CardKind::Basic).unwrap();
    assert!(cards::update(&user, basic.id, &blank("")).await.unwrap().is_some());
}
