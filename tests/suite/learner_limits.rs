//! Limits that differ by learner. An application built on this one registers its own
//! `LearnerLimits`, and each action then asks it for the learner it is working for.

use std::num::NonZeroU64;

use app::actions::cards::{self, NewCard};
use app::actions::{Limit, Refusal, decks, reviews, study};
use app::config::limits::Limits;
use app::models::{CardSource, User};
use app::support::limits::{self, LearnerLimits};
use app::support::names::Name;
use app::support::scheduling::Grade;
use laravel::testing::prelude::*;
use proptest::prelude::*;

use crate::common::samples;

/// The server's settings, with a learner's own number of cards in place of the server's.
fn limits_with(most_cards: Option<u64>, new_cards_per_day: u64, most_reviews: Option<u64>) -> Limits {
    Limits {
        most_cards_per_learner: most_cards.and_then(NonZeroU64::new),
        most_card_bytes_per_learner: None,
        most_tutor_bytes_per_learner: None,
        most_storage_bytes_per_learner: None,
        most_reviews_per_day: most_reviews.and_then(NonZeroU64::new),
        most_reviews_per_learner: None,
        most_deleted_per_learner: None,
        most_feedback_per_day: None,
        most_mcp_calls_per_minute: None,
        longest_query_seconds: None,
        new_cards_per_day,
    }
}

/// An application whose learners with an even id may keep `id % 7 + 1` cards, start two new cards a
/// day and record one review a day, while the rest have no limits.
fn app_with_limits_by_learner() -> Application {
    app::testing::configure()
        .with_services(|app| {
            app.singleton(async |_| {
                Ok(LearnerLimits::new(async |user_id: u64| {
                    Ok(if user_id.is_multiple_of(2) {
                        limits_with(Some(user_id % 7 + 1), 2, Some(1))
                    } else {
                        limits_with(None, 20, None)
                    })
                }))
            });
        })
        .create()
}

fn notes(count: usize) -> Vec<NewCard> {
    (0..count)
        .map(|index| NewCard {
            front: format!("front {index}"),
            back: "back".to_owned(),
            ..NewCard::default()
        })
        .collect()
}

#[laravel::test]
async fn out_of_the_box_every_learner_has_the_servers_settings(app: Application) {
    let user = User::factory().create().await.unwrap();
    let settings = app.config().section::<Limits>().clone();
    let found = limits::of(user.id).await.unwrap();

    assert_eq!(found.most_cards_per_learner, settings.most_cards_per_learner);
    assert_eq!(found.new_cards_per_day, settings.new_cards_per_day);
}

/// Whatever batches each learner adds, a learner keeps cards up to their own limit and no
/// further, and one learner's limit doesn't apply to another.
#[laravel::test(app = app_with_limits_by_learner)]
async fn each_learner_keeps_cards_up_to_their_own_limit(_app: Application) {
    let batches = prop::collection::vec((0usize..4, 1usize..5), 1..12);

    for batches in samples(batches) {
        let learners = [
            User::factory().create().await.unwrap(),
            User::factory().create().await.unwrap(),
            User::factory().create().await.unwrap(),
            User::factory().create().await.unwrap(),
        ];
        let mut kept = [0u64; 4];

        for &(learner, count) in &batches {
            let user = &learners[learner];
            let most = user.id.is_multiple_of(2).then_some(user.id % 7 + 1);
            let deck = decks::find_or_create(user, &Name::new("Deck").unwrap()).await.unwrap();
            let added = cards::create(&deck, cards::checked(notes(count)).unwrap(), CardSource::Web).await;
            let fits = most.is_none_or(|most| kept[learner] + count as u64 <= most);

            match added {
                Ok(cards) => {
                    assert!(fits, "{batches:?}");
                    assert_eq!(cards.len(), count);
                    kept[learner] += count as u64;
                }
                Err(error) => {
                    assert!(!fits, "{batches:?}: {error}");
                    assert_eq!(Refusal::of(&error).and_then(Refusal::limit), Some(Limit::Cards));
                }
            }
        }
    }
}

#[laravel::test(app = app_with_limits_by_learner)]
async fn a_round_and_a_day_of_reviews_follow_the_learners_own_limits(_app: Application) {
    let mut limited = User::factory().create().await.unwrap();
    while !limited.id.is_multiple_of(2) || limited.id % 7 + 1 < 4 {
        limited = User::factory().create().await.unwrap();
    }
    let mut free = User::factory().create().await.unwrap();
    while free.id.is_multiple_of(2) {
        free = User::factory().create().await.unwrap();
    }

    for user in [&limited, &free] {
        let deck = decks::find_or_create(user, &Name::new("Deck").unwrap()).await.unwrap();
        cards::create(&deck, cards::checked(notes(4)).unwrap(), CardSource::Web)
            .await
            .unwrap();
    }

    let round = study::round(&limited, study::Scope::default(), study::RoundSize::default())
        .await
        .unwrap();
    assert_eq!(round.cards.len(), 2);
    let everything = study::round(&free, study::Scope::default(), study::RoundSize::default())
        .await
        .unwrap();
    assert_eq!(everything.cards.len(), 4);

    reviews::record(&limited, round.cards[0].id, Grade::Good, CardSource::Web)
        .await
        .unwrap();
    let second = reviews::record(&limited, round.cards[1].id, Grade::Good, CardSource::Web)
        .await
        .unwrap_err();
    assert_eq!(
        Refusal::of(&second).and_then(Refusal::limit),
        Some(Limit::ReviewsPerDay)
    );

    for card in &everything.cards {
        reviews::record(&free, card.id, Grade::Good, CardSource::Web)
            .await
            .unwrap();
    }
}
