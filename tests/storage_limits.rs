//! Model-based tests of the limits a server may set on what one learner stores: reviews and
//! feedback notes in a day, and the bytes their cards hold. Random steps are played through the
//! tools and checked against a plain count at every step.

mod common;

use app::models::{Card, Feedback, Review};
use laravel::model::create;
use laravel::testing::prelude::*;
use proptest::prelude::*;
use serde_json::Value;

use common::{call, learner, refused, samples, try_call};

const REVIEWS_A_DAY: usize = 5;
const FEEDBACK_A_DAY: usize = 3;
const CARD_BYTES: usize = 60;

fn app_with_limits() -> Application {
    app::testing::configure()
        .with_envs([
            ("MOST_REVIEWS_PER_DAY", "5"),
            ("MOST_FEEDBACK_PER_DAY", "3"),
            ("MOST_CARD_BYTES_PER_LEARNER", "60"),
            ("FEEDBACK_SHARING", "never"),
        ])
        .create()
}

#[derive(Clone, Debug)]
enum Step {
    /// Review this many cards in one call, the first with this request id when there is one.
    Review {
        cards: usize,
        request_id: Option<usize>,
    },
    Feedback,
    NextDay,
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let step = prop_oneof![
        4 => (1usize..=4, prop::option::of(0usize..3)).prop_map(|(cards, request_id)| Step::Review { cards, request_id }),
        3 => Just(Step::Feedback),
        1 => Just(Step::NextDay),
    ];

    prop::collection::vec(step, 1..14)
}

#[laravel::test(app = app_with_limits)]
async fn a_day_takes_reviews_and_feedback_up_to_the_servers_limits(app: Application) {
    for (case, steps) in samples(steps()).enumerate() {
        app.travel_back();
        app.travel((100 * case as i64).days());

        let (user, token) = learner().await;
        let notes: Vec<Value> = (0..4).map(|_| json!({ "front": "Q", "back": "A" })).collect();
        let created = call(&app, &token, "create_cards", json!({ "deck": "Deck", "cards": notes })).await;
        let card_ids: Vec<u64> = serde_json::from_value(created["card_ids"].clone()).unwrap();

        let mut reviews_today = 0;
        let mut reviews_kept = 0;
        let mut request_ids_used = std::collections::BTreeSet::new();
        let mut feedback_today = 0;
        let mut feedback_kept = 0;

        for step in &steps {
            match *step {
                Step::Review { cards, request_id } => {
                    let reviews: Vec<Value> = card_ids[..cards]
                        .iter()
                        .enumerate()
                        .map(|(index, id)| match request_id.filter(|_| index == 0) {
                            Some(request_id) => {
                                json!({ "card_id": id, "grade": "good", "request_id": format!("r{request_id}") })
                            }
                            None => json!({ "card_id": id, "grade": "good" }),
                        })
                        .collect();
                    // A review sent before with the same request id is answered again, not recorded.
                    let repeated = request_id.is_some_and(|id| request_ids_used.contains(&id));
                    let new = cards - usize::from(repeated);
                    let result = try_call(&app, &token, "record_reviews", json!({ "reviews": reviews })).await;

                    if reviews_today + new <= REVIEWS_A_DAY {
                        assert!(!refused(&result), "{steps:?}: {result}");
                        reviews_today += new;
                        reviews_kept += new;
                        request_ids_used.extend(request_id);
                    } else {
                        assert!(refused(&result), "{steps:?}: {result}");
                        assert!(result.to_string().contains("5 reviews a day"), "{result}");
                    }
                }
                Step::Feedback => {
                    let result = try_call(&app, &token, "send_feedback", json!({ "message": "A note" })).await;

                    if feedback_today < FEEDBACK_A_DAY {
                        assert!(!refused(&result), "{steps:?}: {result}");
                        feedback_today += 1;
                        feedback_kept += 1;
                    } else {
                        assert!(refused(&result), "{steps:?}: {result}");
                        assert!(result.to_string().contains("3 feedback notes a day"), "{result}");
                    }
                }
                Step::NextDay => {
                    app.travel(1.days());
                    reviews_today = 0;
                    feedback_today = 0;
                }
            }

            let reviews = Review::query()
                .filter(Review::user_id.eq(user.id))
                .count()
                .await
                .unwrap();
            let feedback = Feedback::query()
                .filter(Feedback::user_id.eq(user.id))
                .count()
                .await
                .unwrap();
            assert_eq!(reviews, reviews_kept as u64, "{steps:?}");
            assert_eq!(feedback, feedback_kept as u64, "{steps:?}");
        }
    }
}

#[derive(Clone, Debug)]
struct Note {
    kind: &'static str,
    front: String,
    back: String,
    html: Option<String>,
}

impl Note {
    /// The bytes its cards hold: a reverse note is kept as two cards.
    fn bytes(&self) -> usize {
        let sides = self.front.len() + self.back.len();

        match self.kind {
            "reverse" => 2 * sides,
            _ => sides + self.html.as_ref().map_or(0, String::len),
        }
    }

    fn json(&self) -> Value {
        json!({ "kind": self.kind, "front": self.front, "back": self.back, "html": self.html })
    }
}

/// One-, two- and three-byte letters, so the limit can't be one in characters.
fn letters(most: usize) -> impl Strategy<Value = String> {
    (prop::sample::select(vec!['a', 'é', '語']), 1..=most).prop_map(|(letter, count)| letter.to_string().repeat(count))
}

fn note() -> impl Strategy<Value = Note> {
    prop_oneof![
        (letters(6), letters(6)).prop_map(|(front, back)| Note {
            kind: "basic",
            front,
            back,
            html: None
        }),
        (letters(4), letters(4)).prop_map(|(front, back)| Note {
            kind: "reverse",
            front,
            back,
            html: None
        }),
        (letters(3), letters(3), letters(8)).prop_map(|(front, back, html)| Note {
            kind: "custom",
            front,
            back,
            html: Some(html),
        }),
    ]
}

#[laravel::test(app = app_with_limits)]
async fn a_learners_cards_hold_up_to_the_servers_bytes(app: Application) {
    let calls = prop::collection::vec(prop::collection::vec(note(), 1..3), 1..8);

    for calls in samples(calls) {
        let (user, token) = learner().await;
        let mut kept = 0;

        for notes in &calls {
            let adding: usize = notes.iter().map(Note::bytes).sum();
            let sent: Vec<Value> = notes.iter().map(Note::json).collect();
            let result = try_call(&app, &token, "create_cards", json!({ "deck": "Deck", "cards": sent })).await;

            if kept + adding <= CARD_BYTES {
                assert!(!refused(&result), "{calls:?}: {result}");
                kept += adding;
            } else {
                assert!(refused(&result), "{calls:?}: {result}");
                assert!(result.to_string().contains("60 bytes"), "{result}");
            }

            let cards = Card::query().filter(Card::user_id.eq(user.id)).get().await.unwrap();
            let stored: usize = cards
                .iter()
                .map(|card| card.front.len() + card.back.len() + card.html.as_ref().map_or(0, String::len))
                .sum();
            assert_eq!(stored, kept, "{calls:?}");
        }
    }
}

/// Without the settings, as on a server of one's own, nothing is limited.
#[laravel::test]
async fn a_server_without_the_settings_has_no_such_limits(app: Application) {
    let (_, token) = learner().await;
    let notes: Vec<Value> = (0..8)
        .map(|_| json!({ "front": "Q".repeat(40), "back": "A" }))
        .collect();
    let created = call(&app, &token, "create_cards", json!({ "deck": "Deck", "cards": notes })).await;
    let reviews: Vec<Value> = created["card_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| json!({ "card_id": id, "grade": "good" }))
        .collect();

    call(&app, &token, "record_reviews", json!({ "reviews": reviews })).await;
    for _ in 0..5 {
        call(
            &app,
            &token,
            "send_feedback",
            json!({ "message": "A note", "share_with_liquidsrs": false }),
        )
        .await;
    }
}

async fn holds_the_learners_count(user: &app::models::User) -> bool {
    let learner = user.id as i64;
    let held = laravel::db::query!(
        "SELECT COUNT(*) FROM pg_locks
         WHERE locktype = 'advisory' AND pid = pg_backend_pid() AND granted
           AND objsubid = 1 AND ((classid::int8 << 32) | objid::int8) = {learner}"
    )
    .scalar::<i64>()
    .await
    .unwrap();

    held.unwrap_or(0) > 0
}

/// Two calls that add to a counted set at once must not both read the count before either
/// writes, so adding a deck or cards holds the learner's count until the request ends.
#[laravel::test]
async fn adding_a_deck_or_cards_holds_the_learners_count(_app: Application) {
    // Issuing a token holds the count too, so these learners have none.
    let user = app::models::User::factory().create().await.unwrap();
    let other = app::models::User::factory().create().await.unwrap();
    assert!(!holds_the_learners_count(&user).await);

    let deck = app::actions::decks::find_or_create(&user, &app::support::names::Name::new("Deck").unwrap())
        .await
        .unwrap();
    assert!(holds_the_learners_count(&user).await);
    assert!(!holds_the_learners_count(&other).await);

    let other_deck = create!(app::models::Deck {
        user_id: other.id,
        name: "Theirs"
    })
    .await
    .unwrap();
    let notes = app::actions::cards::checked(vec![app::actions::cards::NewCard {
        front: "Q".to_owned(),
        ..Default::default()
    }])
    .unwrap();
    app::actions::cards::create(&other_deck, notes, app::models::CardSource::Mcp)
        .await
        .unwrap();
    assert!(holds_the_learners_count(&other).await);
    let _ = deck;
}
