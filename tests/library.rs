//! The sample public decks the seeder adds, and copying them into learners' accounts, checked
//! against a model of which copies exist after random sequences of adds.

mod common;

use std::collections::BTreeMap;

use app::actions::cards::MOST_DELETIONS_PER_NOTE;
use app::actions::public_decks;
use app::models::{Card, CardKind, Deck, PublicDeck, PublicDeckCard, User};
use app::seeders;
use laravel::model::create;
use laravel::testing::prelude::*;
use proptest::prelude::*;

use common::samples;

/// The seeded decks, and how many cards each becomes in an account: ten words studied both ways,
/// and a cloze note with two deletions plus one custom card.
const SAMPLES: [(&str, u64); 2] = [("mandarin-first-words", 20), ("custom-card-demo", 3)];

#[laravel::test]
async fn the_seeder_adds_a_test_learner_and_the_sample_decks(app: Application) {
    app.seed(seeders::database).await;

    assert!(
        User::first_where(User::email.eq("test@example.com"))
            .await
            .unwrap()
            .is_some()
    );

    let mandarin = PublicDeck::first_where(PublicDeck::slug.eq("mandarin-first-words"))
        .await
        .unwrap()
        .unwrap();
    let cards = mandarin.cards().get().await.unwrap();
    assert_eq!(cards.len(), 10);
    assert!(cards.iter().all(|card| card.kind == CardKind::Reverse));

    let demo = PublicDeck::first_where(PublicDeck::slug.eq("custom-card-demo"))
        .await
        .unwrap()
        .unwrap();
    let kinds: Vec<CardKind> = demo.cards().get().await.unwrap().iter().map(|card| card.kind).collect();
    assert_eq!(kinds, [CardKind::Cloze, CardKind::Custom]);
}

/// Adding a public deck makes one copy per learner, with every card, and adding it again returns
/// that copy, whatever else the learner or anyone else added in between.
#[laravel::test]
async fn each_learner_gets_one_copy_of_each_public_deck(app: Application) {
    app.seed(seeders::public_decks).await;

    let adds = prop::collection::vec((0usize..2, 0..SAMPLES.len()), 1..10);

    for adds in samples(adds) {
        let learners = [
            User::factory().create().await.unwrap(),
            User::factory().create().await.unwrap(),
        ];
        let mut copies: BTreeMap<(usize, usize), u64> = BTreeMap::new();

        for &(learner, sample) in &adds {
            let (slug, cards) = SAMPLES[sample];
            let user = &learners[learner];
            let public_deck = PublicDeck::first_where(PublicDeck::slug.eq(slug))
                .await
                .unwrap()
                .unwrap();

            let deck = public_decks::add_to_account(user, &public_deck).await.unwrap();

            assert_eq!(deck.user_id, user.id);
            assert_eq!(deck.public_deck_id, Some(public_deck.id));
            assert_eq!(*copies.entry((learner, sample)).or_insert(deck.id), deck.id, "{adds:?}");
            assert_eq!(
                Card::query().filter(Card::deck_id.eq(deck.id)).count().await.unwrap(),
                cards
            );
        }

        for (learner, user) in learners.iter().enumerate() {
            let decks = Deck::query().filter(Deck::user_id.eq(user.id)).count().await.unwrap();

            assert_eq!(
                decks,
                copies.keys().filter(|(owner, _)| *owner == learner).count() as u64
            );
        }
    }
}

/// A public deck is copied only when its cards follow the rules every other card does, and a
/// deck that doesn't is not copied in part.
#[laravel::test]
async fn a_public_deck_with_a_note_over_the_limits_is_not_copied(_app: Application) {
    let user = User::factory().create().await.unwrap();
    let deletions: String = (1..=MOST_DELETIONS_PER_NOTE + 1)
        .map(|index| format!("{{{{c{index}::x}}}}"))
        .collect();
    let public_deck = create!(PublicDeck {
        slug: "too-many-deletions",
        title: "Too many deletions",
        description: "",
    })
    .await
    .unwrap();
    create!(PublicDeckCard {
        public_deck_id: public_deck.id,
        kind: CardKind::Basic,
        front: "Fine",
        back: "",
    })
    .await
    .unwrap();
    create!(PublicDeckCard {
        public_deck_id: public_deck.id,
        kind: CardKind::Cloze,
        front: deletions,
        back: "",
    })
    .await
    .unwrap();

    let refused = public_decks::add_to_account(&user, &public_deck).await.unwrap_err();

    assert_eq!(refused.status(), 422);
    assert!(refused.to_string().contains("deletions"), "{refused}");
    assert_eq!(
        Deck::query().filter(Deck::user_id.eq(user.id)).count().await.unwrap(),
        0
    );
    assert_eq!(
        Card::query().filter(Card::user_id.eq(user.id)).count().await.unwrap(),
        0
    );
}
