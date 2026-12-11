//! Archives: exporting a learner's decks, cards and reviews and importing them elsewhere. Random
//! review histories are checked against the schedule recorded where they happened, and against
//! importing the same reviews in another order.

mod common;

use app::actions::archives::{self, Archive, Imported};
use app::actions::cards::{self, NewCard};
use app::actions::{Limit, Refusal, decks, reviews};
use app::models::{Card, CardKind, CardSource, CardState, Review, User};
use app::support::names::Name;
use app::support::scheduling::Grade;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use proptest::prelude::*;
use serde_json::Value;

use common::samples;

fn grade() -> impl Strategy<Value = Grade> {
    prop::sample::select(vec![Grade::Again, Grade::Hard, Grade::Good, Grade::Easy])
}

/// What a card's schedule is, compared loosely where floating point and rounding to the
/// database's precision may differ.
#[derive(Debug)]
struct Schedule {
    due_at: Timestamp,
    stability: Option<f64>,
    difficulty: Option<f64>,
    reps: i32,
    lapses: i32,
}

impl Schedule {
    fn assert_matches(&self, other: &Self, context: &str) {
        let apart = self.due_at.duration_since(other.due_at).as_secs_f64().abs();
        let close = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (Some(a), Some(b)) => (a - b).abs() <= 1e-6 * a.abs().max(1.0),
            (None, None) => true,
            _ => false,
        };

        // A card never reviewed is new wherever it is, due from when it arrived.
        assert!(
            self.reps == 0 || apart < 1.0,
            "due {} vs {}: {context}",
            self.due_at,
            other.due_at
        );
        assert!(
            close(self.stability, other.stability),
            "{self:?} vs {other:?}: {context}"
        );
        assert!(
            close(self.difficulty, other.difficulty),
            "{self:?} vs {other:?}: {context}"
        );
        assert_eq!((self.reps, self.lapses), (other.reps, other.lapses), "{context}");
    }
}

async fn schedules(user: &User) -> Vec<(String, Schedule)> {
    let cards = Card::query()
        .filter(Card::user_id.eq(user.id))
        .order_by(Card::id)
        .get()
        .await
        .unwrap();
    let mut schedules = Vec::new();

    for card in cards {
        let state = CardState::query()
            .filter(CardState::card_id.eq(card.id))
            .first()
            .await
            .unwrap()
            .unwrap();

        schedules.push((
            card.uid.to_string(),
            Schedule {
                due_at: state.due_at,
                stability: state.stability,
                difficulty: state.difficulty,
                reps: state.reps,
                lapses: state.lapses,
            },
        ));
    }

    schedules.sort_by(|a, b| a.0.cmp(&b.0));
    schedules
}

/// An archive without when each deck and card last changed, which differs between accounts that
/// imported an undated archive at different times.
fn undated(archive: Archive) -> Value {
    let mut value = serde_json::to_value(archive).unwrap();
    for deck in value["decks"].as_array_mut().unwrap() {
        deck.as_object_mut().unwrap().remove("updated_at");
        for card in deck["cards"].as_array_mut().unwrap() {
            card.as_object_mut().unwrap().remove("updated_at");
        }
    }
    value
}

fn archive(value: Value) -> Archive {
    serde_json::from_value(value).unwrap()
}

/// A learner reviews random cards over random days. Their archive, imported into a new account,
/// gives the same decks, cards, reviews and schedules, and importing it again adds nothing.
#[laravel::test]
async fn an_archive_moves_an_account_with_its_schedules(app: Application) {
    let days = prop::collection::vec((0u8..4, prop::collection::vec((0usize..3, grade()), 0..4)), 1..6);

    for (case, days) in samples(days).enumerate() {
        app.travel_back();
        app.travel((1_000 * case as i64).days());

        let from = User::factory().create().await.unwrap();
        let to = User::factory().create().await.unwrap();
        let deck = decks::find_or_create(&from, &Name::new("Spanish").unwrap())
            .await
            .unwrap();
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
        ];
        let made = cards::create(&deck, cards::checked(notes).unwrap(), CardSource::Web)
            .await
            .unwrap();

        for (wait, grades) in &days {
            app.travel(i64::from(*wait).days());

            for (index, grade) in grades {
                reviews::record(&from, made[*index].id, *grade, CardSource::Mcp)
                    .await
                    .unwrap();
                app.travel(1.minute());
            }
        }

        let exported = archives::export(&from).await.unwrap();
        let json = serde_json::to_value(&exported).unwrap();
        let read_back = archive(json.clone());
        let recorded = Review::query()
            .filter(Review::user_id.eq(from.id))
            .count()
            .await
            .unwrap();

        let imported = archives::import(&to, &read_back).await.unwrap();

        assert_eq!((imported.decks, imported.cards), (1, 3), "{days:?}");
        assert_eq!(imported.reviews as u64, recorded, "{days:?}");
        assert_eq!(
            serde_json::to_value(archives::export(&to).await.unwrap()).unwrap(),
            json
        );

        let original = schedules(&from).await;
        let copy = schedules(&to).await;
        assert_eq!(original.len(), copy.len());
        for ((uid, schedule), (copy_uid, copied)) in original.iter().zip(&copy) {
            assert_eq!(uid, copy_uid);
            schedule.assert_matches(copied, &format!("{days:?}"));
        }

        assert_eq!(archives::import(&to, &read_back).await.unwrap(), Imported::default());
        assert_eq!(archives::import(&from, &read_back).await.unwrap(), Imported::default());
    }
}

/// Reviews of one card reach an account in two archives, in either order, or in one. Every way
/// gives the same schedule, which is what lets two servers each add reviews and meet again.
#[laravel::test]
async fn reviews_in_any_order_give_one_schedule(app: Application) {
    let _ = &app;
    let history = prop::collection::vec((1u32..200_000, grade(), any::<bool>()), 1..12);

    for history in samples(history) {
        let start: Timestamp = "2020-01-01T00:00:00Z".parse().unwrap();
        let mut at = start;
        let mut all = Vec::new();
        let mut first = Vec::new();
        let mut second = Vec::new();

        for (gap, grade, in_first) in &history {
            at = at
                .checked_add(laravel::time::SignedDuration::from_secs(i64::from(*gap)))
                .unwrap();
            let review = json!({ "uid": laravel::str::uuid(), "grade": grade, "reviewed_at": at });

            all.push(review.clone());
            if *in_first {
                first.push(review)
            } else {
                second.push(review)
            }
        }

        let card_uid = laravel::str::uuid();
        let deck_uid = laravel::str::uuid();
        let with = |reviews: &[Value]| {
            archive(json!({
                "liquidsrs_archive": 1,
                "decks": [{
                    "uid": deck_uid,
                    "name": "Deck",
                    "cards": [{ "uid": card_uid, "kind": "basic", "front": "Q", "back": "A", "reviews": reviews }],
                }],
            }))
        };

        let together = User::factory().create().await.unwrap();
        let in_order = User::factory().create().await.unwrap();
        let reversed = User::factory().create().await.unwrap();

        archives::import(&together, &with(&all)).await.unwrap();
        archives::import(&in_order, &with(&first)).await.unwrap();
        archives::import(&in_order, &with(&second)).await.unwrap();
        archives::import(&reversed, &with(&second)).await.unwrap();
        archives::import(&reversed, &with(&first)).await.unwrap();

        let expected = schedules(&together).await;
        assert_eq!(expected[0].1.reps as usize, history.len());

        for user in [&in_order, &reversed] {
            let got = schedules(user).await;
            expected[0].1.assert_matches(&got[0].1, &format!("{history:?}"));
            assert_eq!(
                undated(archives::export(user).await.unwrap()),
                undated(archives::export(&together).await.unwrap()),
            );
        }
    }
}

#[laravel::test]
async fn an_archive_with_something_wrong_adds_nothing(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let card = |extra: Value| {
        let mut card = json!({ "uid": laravel::str::uuid(), "kind": "basic", "front": "Q", "back": "A" });
        card.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        card
    };
    let deck = |cards: Vec<Value>| json!({ "uid": laravel::str::uuid(), "name": "Deck", "cards": cards });
    let shared = laravel::str::uuid();
    let tomorrow = laravel::now()
        .timestamp()
        .checked_add(laravel::time::SignedDuration::from_hours(24))
        .unwrap();

    let wrong = [
        json!({ "liquidsrs_archive": 2, "decks": [] }),
        json!({ "liquidsrs_archive": 1, "decks": [deck(vec![card(json!({}))]), deck(vec![])] }),
        json!({ "liquidsrs_archive": 1, "decks": [deck(vec![card(json!({ "front": " " }))])] }),
        json!({ "liquidsrs_archive": 1, "decks": [deck(vec![card(json!({ "html": "<b>x</b>" }))])] }),
        json!({ "liquidsrs_archive": 1, "decks": [deck(vec![card(json!({ "kind": "custom" }))])] }),
        json!({ "liquidsrs_archive": 1, "decks": [deck(vec![card(json!({ "kind": "cloze", "front": "{{c1::a}}", "cloze_index": 2 }))])] }),
        json!({ "liquidsrs_archive": 1, "decks": [deck(vec![card(json!({ "cloze_index": 1 }))])] }),
        json!({ "liquidsrs_archive": 1, "decks": [deck(vec![card(json!({ "kind": "reverse", "back": "" }))])] }),
        json!({ "liquidsrs_archive": 1, "decks": [deck(vec![card(json!({ "front": "x".repeat(10_001) }))])] }),
        json!({ "liquidsrs_archive": 1, "decks": [deck(vec![card(json!({ "uid": shared })), card(json!({ "uid": shared }))])] }),
        json!({ "liquidsrs_archive": 1, "decks": [deck(vec![card(json!({
            "reviews": [{ "uid": laravel::str::uuid(), "grade": "good", "reviewed_at": tomorrow }],
        }))])] }),
        json!({ "liquidsrs_archive": 1, "decks": [{ "uid": laravel::str::uuid(), "name": " ", "cards": [] }] }),
    ];

    for value in wrong {
        let error = archives::import(&user, &archive(value.clone())).await.unwrap_err();

        assert_eq!(error.status(), 422, "{value}");
        assert!(Refusal::of(&error).is_some(), "{value}");
        assert!(archives::export(&user).await.unwrap().decks.is_empty(), "{value}");
    }
}

fn app_with_two_cards() -> Application {
    app::testing::configure()
        .with_envs([("MOST_CARDS_PER_LEARNER", "2"), ("MOST_REVIEWS_PER_DAY", "2")])
        .create()
}

#[laravel::test(app = app_with_two_cards)]
async fn an_archive_fits_the_learners_limits(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let card = |reviews: Vec<Value>| json!({ "uid": laravel::str::uuid(), "kind": "basic", "front": "Q", "back": "A", "reviews": reviews });
    let review = |at: &str| json!({ "uid": laravel::str::uuid(), "grade": "good", "reviewed_at": at });

    let three_cards = archive(json!({ "liquidsrs_archive": 1, "decks": [{
        "uid": laravel::str::uuid(), "name": "Deck", "cards": [card(vec![]), card(vec![]), card(vec![])],
    }] }));
    let error = archives::import(&user, &three_cards).await.unwrap_err();
    assert_eq!(Refusal::of(&error).and_then(Refusal::limit), Some(Limit::Cards));

    let busy_day = archive(json!({ "liquidsrs_archive": 1, "decks": [{
        "uid": laravel::str::uuid(), "name": "Deck", "cards": [card(vec![
            review("2026-01-01T08:00:00Z"), review("2026-01-01T09:00:00Z"), review("2026-01-01T10:00:00Z"),
        ])],
    }] }));
    let error = archives::import(&user, &busy_day).await.unwrap_err();
    assert_eq!(Refusal::of(&error).and_then(Refusal::limit), Some(Limit::ReviewsPerDay));

    let spread_out = archive(json!({ "liquidsrs_archive": 1, "decks": [{
        "uid": laravel::str::uuid(), "name": "Deck", "cards": [card(vec![
            review("2026-01-01T08:00:00Z"), review("2026-01-01T09:00:00Z"), review("2026-01-02T10:00:00Z"),
        ])],
    }] }));
    let imported = archives::import(&user, &spread_out).await.unwrap();
    assert_eq!((imported.decks, imported.cards, imported.reviews), (1, 1, 3));
}

/// A deck the learner already has by name takes the archive's cards.
#[laravel::test]
async fn a_deck_of_the_same_name_takes_the_cards(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    decks::find_or_create(&user, &Name::new("Spanish").unwrap())
        .await
        .unwrap();

    let imported = archives::import(
        &user,
        &archive(json!({ "liquidsrs_archive": 1, "decks": [{
            "uid": laravel::str::uuid(), "name": "Spanish",
            "cards": [{ "uid": laravel::str::uuid(), "kind": "cloze", "front": "{{c1::Hola}} amigo", "cloze_index": 1 }],
        }] })),
    )
    .await
    .unwrap();

    assert_eq!((imported.decks, imported.cards), (0, 1));
    let exported = archives::export(&user).await.unwrap();
    assert_eq!(exported.decks.len(), 1);
    assert_eq!(exported.decks[0].cards.len(), 1);
}
