//! Model-based test of reviewing: random sequences of grades and waits, played through the MCP
//! tools, agree at every step with a model built from the FSRS scheduler and the plain rules of
//! the study summary (current and longest streak, retention, what is due and what is slipping), for all the learner's
//! cards and for each of their decks.

use std::collections::BTreeSet;

use app::actions::{decks, study};
use app::models::CardState;
use app::support::names::Name;
use app::support::scheduling::{self, Grade, Memory};
use laravel::testing::prelude::*;
use laravel::time::civil::Date;
use laravel::time::{SignedDuration, Timestamp, ToSpan, ZonedDateTime};
use proptest::prelude::*;
use serde_json::Value;

use crate::common::{call, learner, samples};

/// The learner's own cards, plus one more index for a card that belongs to someone else.
const OWN_CARDS: usize = 3;
const SOMEONE_ELSES: usize = OWN_CARDS;
/// The deck each of the learner's cards goes into.
const DECKS: [&str; 2] = ["Mine", "Other"];
const DECK_OF: [usize; OWN_CARDS] = [0, 0, 1];

#[derive(Clone, Debug)]
enum Step {
    Review(Vec<(usize, Grade)>),
    Wait(i64),
}

fn grade() -> impl Strategy<Value = Grade> {
    prop::sample::select(vec![Grade::Again, Grade::Hard, Grade::Good, Grade::Easy])
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let step = prop_oneof![
        3 => prop::collection::vec((0..=SOMEONE_ELSES, grade()), 1..4).prop_map(Step::Review),
        2 => (1i64..=36).prop_map(Step::Wait),
        1 => (2i64..=12).prop_map(|days| Step::Wait(days * 24)),
    ];

    prop::collection::vec(step, 1..16)
}

#[derive(Clone, Debug, Default)]
struct CardModel {
    memory: Option<Memory>,
    last_reviewed_at: Option<Timestamp>,
    due_at: Option<Timestamp>,
    reps: i32,
    lapses: i32,
}

#[derive(Clone, Debug)]
struct ReviewModel {
    card: usize,
    at: ZonedDateTime,
    grade: Grade,
    had_memory: bool,
}

#[derive(Debug, Default)]
struct Model {
    cards: Vec<CardModel>,
    reviews: Vec<ReviewModel>,
}

impl Model {
    /// What reviewing a card now should record, by the scheduler's own rules.
    fn review(&mut self, card: usize, grade: Grade, now: &ZonedDateTime) -> (Timestamp, scheduling::Outcome) {
        let at = now.timestamp();
        let model = &mut self.cards[card];
        let elapsed_days = model
            .last_reviewed_at
            .map_or(0.0, |last| at.duration_since(last).as_secs_f64().max(0.0) / 86_400.0);
        let outcome = scheduling::schedule(model.memory, elapsed_days, grade).unwrap();
        let due_at = at
            .checked_add(SignedDuration::from_secs_f64(outcome.interval_days * 86_400.0))
            .unwrap();

        self.reviews.push(ReviewModel {
            card,
            at: now.clone(),
            grade,
            had_memory: model.memory.is_some(),
        });
        model.lapses += i32::from(model.memory.is_some() && grade == Grade::Again);
        model.reps += 1;
        model.memory = Some(outcome.memory);
        model.last_reviewed_at = Some(at);
        model.due_at = Some(due_at);

        (due_at, outcome)
    }

    /// The summary of every card, or of one deck's.
    fn summary(&self, now: &ZonedDateTime, deck: Option<usize>) -> Value {
        let in_scope = move |card: usize| deck.is_none_or(|deck| DECK_OF[card] == deck);
        let reviews: Vec<&ReviewModel> = self.reviews.iter().filter(|review| in_scope(review.card)).collect();
        let since = |at: ZonedDateTime| reviews.clone().into_iter().filter(move |review| review.at >= at);
        let recalls: Vec<_> = since(now.minus(30.days())).filter(|review| review.had_memory).collect();
        let remembered = recalls.iter().filter(|review| review.grade != Grade::Again).count();
        let mut slipping: Vec<(usize, i32)> = self
            .cards
            .iter()
            .enumerate()
            .filter(|&(index, card)| in_scope(index) && card.lapses > 0)
            .map(|(index, card)| (index, card.lapses))
            .collect();
        slipping.sort_by_key(|&(index, lapses)| (-lapses, index));
        slipping.truncate(5);

        json!({
            "total_cards": (0..OWN_CARDS).filter(|&card| in_scope(card)).count(),
            "due_now": self
                .cards
                .iter()
                .enumerate()
                .filter(|&(index, card)| in_scope(index) && card.due_at.is_some_and(|due| due <= now.timestamp()))
                .count(),
            "new_cards": self
                .cards
                .iter()
                .enumerate()
                .filter(|&(index, card)| in_scope(index) && card.due_at.is_none())
                .count(),
            "reviews_today": since(now.start_of_day().unwrap()).count(),
            "reviews_last_7_days": since(now.minus(7.days())).count(),
            "streak_days": Self::streak(&reviews, now.date()),
            "longest_streak_days": Self::longest_streak(&reviews),
            "studied_today": reviews.iter().any(|review| review.at.date() == now.date()),
            "time_zone": "UTC",
            "retention_last_30_days": (!recalls.is_empty()).then(|| remembered as f64 / recalls.len() as f64),
            "slipping": slipping,
        })
    }

    /// Days in a row with a review, counted back from today, or from yesterday if today has none yet.
    fn streak(reviews: &[&ReviewModel], today: Date) -> u32 {
        let days: BTreeSet<Date> = reviews.iter().map(|review| review.at.date()).collect();
        let mut day = if days.contains(&today) {
            today
        } else {
            today.yesterday().unwrap()
        };
        let mut streak = 0;

        while days.contains(&day) {
            streak += 1;
            day = day.yesterday().unwrap();
        }

        streak
    }

    fn longest_streak(reviews: &[&ReviewModel]) -> u32 {
        let days: BTreeSet<Date> = reviews.iter().map(|review| review.at.date()).collect();

        days.iter()
            .map(|&day| {
                let mut run = 1;
                let mut next = day.tomorrow().unwrap();
                while days.contains(&next) {
                    run += 1;
                    next = next.tomorrow().unwrap();
                }
                run
            })
            .max()
            .unwrap_or(0)
    }
}

fn close(left: f64, right: f64) -> bool {
    (left - right).abs() <= 1e-9 * left.abs().max(1.0)
}

#[laravel::test]
async fn reviewing_agrees_with_the_model(app: Application) {
    for (case, steps) in samples(steps()).enumerate() {
        // Each case starts on a later day, so it gets its own window of the MCP rate limit.
        app.travel_back();
        app.freeze_second();
        app.travel((100 * case as i64).days());

        let (user, token) = learner().await;
        let (_, stranger) = learner().await;
        let mut card_ids = Vec::new();

        for (index, &deck) in DECK_OF.iter().enumerate() {
            let front = json!({ "front": format!("Question {index}"), "back": "Answer" });
            let created = call(
                &app,
                &token,
                "create_cards",
                json!({ "deck": DECKS[deck], "cards": [front] }),
            )
            .await;
            card_ids.push(created["card_ids"][0].as_u64().unwrap());
        }
        let theirs = call(
            &app,
            &stranger,
            "create_cards",
            json!({ "deck": "Mine", "cards": [{ "front": "Not yours", "back": "No" }] }),
        )
        .await;
        let mut deck_rows = Vec::new();
        for name in DECKS {
            deck_rows.push(decks::find(&user, &Name::new(name).unwrap()).await.unwrap().unwrap());
        }
        let arguments = |scope: Option<usize>| match scope {
            Some(deck) => json!({ "deck": DECKS[deck] }),
            None => json!({}),
        };
        card_ids.push(theirs["card_ids"][0].as_u64().unwrap());

        let mut model = Model {
            cards: vec![CardModel::default(); OWN_CARDS],
            ..Model::default()
        };

        for step in &steps {
            let now = laravel::now();

            match step {
                Step::Wait(hours) => {
                    app.travel(hours.hours());
                }
                Step::Review(reviews) => {
                    let sent: Vec<Value> = reviews
                        .iter()
                        .map(|(card, grade)| json!({ "card_id": card_ids[*card], "grade": grade }))
                        .collect();
                    let answer = call(&app, &token, "record_reviews", json!({ "reviews": sent })).await;
                    let mut recorded = answer["recorded"].as_array().unwrap().iter();
                    let mut unknown = Vec::new();

                    for &(card, grade) in reviews {
                        if card == SOMEONE_ELSES {
                            unknown.push(card_ids[card]);
                            continue;
                        }

                        let (due_at, outcome) = model.review(card, grade, &now);
                        let got = recorded.next().expect("a recorded review for each own card");
                        let got_due: Timestamp = got["due_at"].as_str().unwrap().parse().unwrap();

                        assert_eq!(got["card_id"], card_ids[card], "{steps:#?}");
                        assert_eq!(got_due, due_at, "due date after {step:?} in {steps:#?}");
                        assert!(close(got["interval_days"].as_f64().unwrap(), outcome.interval_days));
                        assert!(close(got["stability"].as_f64().unwrap(), outcome.memory.stability));
                        assert!(close(got["difficulty"].as_f64().unwrap(), outcome.memory.difficulty));
                    }

                    assert!(recorded.next().is_none(), "{answer}");
                    assert_eq!(answer["unknown_card_ids"], json!(unknown), "{steps:#?}");
                }
            }

            for (card, expected) in model.cards.iter().enumerate() {
                let state = CardState::first_where(CardState::card_id.eq(card_ids[card]))
                    .await
                    .unwrap()
                    .unwrap();

                assert_eq!(
                    (state.reps, state.lapses),
                    (expected.reps, expected.lapses),
                    "{steps:#?}"
                );
            }

            let now = laravel::now();

            for scope in [None, Some(0), Some(1)] {
                let mut summary = call(&app, &token, "study_summary", arguments(scope)).await;
                let slipping: Vec<(usize, i32)> = summary["slipping"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|slip| {
                        let card = card_ids.iter().position(|&id| slip["card_id"] == id).unwrap();
                        (card, i32::try_from(slip["lapses"].as_i64().unwrap()).unwrap())
                    })
                    .collect();
                summary["slipping"] = json!(slipping);
                let expected = model.summary(&now, scope);
                let direct = study::summary(&user, scope.map(|deck| &deck_rows[deck])).await.unwrap();
                assert_eq!(
                    direct.retention_last_30_days.is_some(),
                    !expected["retention_last_30_days"].is_null(),
                    "{steps:#?}"
                );

                let retention = (&summary["retention_last_30_days"], &expected["retention_last_30_days"]);
                match retention {
                    (Value::Null, Value::Null) => {}
                    (got, want) => assert!(
                        close(got.as_f64().unwrap(), want.as_f64().unwrap()),
                        "retention {got} vs {want} in {steps:#?}"
                    ),
                }
                summary["retention_last_30_days"] = expected["retention_last_30_days"].clone();

                assert_eq!(
                    summary, expected,
                    "summary of {scope:?} after {step:?} at {now} in {steps:#?}"
                );
            }
        }
    }
}

/// Every number a grade can have maps back to the same grade, and no other number is a grade.
#[test]
fn grades_and_their_numbers_round_trip() {
    for number in i16::MIN..=i16::MAX {
        match Grade::from_number(number) {
            Some(grade) => assert_eq!(grade.number(), number),
            None => assert!(!(1..=4).contains(&number), "{number} should be a grade"),
        }
    }
}
