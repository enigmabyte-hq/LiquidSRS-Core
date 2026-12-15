//! Model-based tests of the limits a server may set on what one learner stores: reviews and
//! feedback notes in a day, and the bytes their cards hold. Random steps are played through the
//! tools and checked against a plain count at every step.

use app::models::{Card, Feedback, Review};
use laravel::model::create;
use laravel::testing::prelude::*;
use proptest::prelude::*;
use serde_json::Value;

use crate::common::{call, learner, refused, samples, try_call};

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

/// Notes sent on earlier days don't count toward today's.
#[laravel::test(app = app_with_limits)]
async fn yesterdays_feedback_leaves_today_free(app: Application) {
    let (_, token) = learner().await;
    for _ in 0..FEEDBACK_A_DAY {
        let result = try_call(&app, &token, "send_feedback", json!({ "message": "A note" })).await;
        assert!(!refused(&result), "{result}");
    }
    let refused_today = try_call(&app, &token, "send_feedback", json!({ "message": "A note" })).await;
    assert!(refused(&refused_today), "{refused_today}");

    app.travel(1.days());

    let result = try_call(&app, &token, "send_feedback", json!({ "message": "A note" })).await;
    assert!(!refused(&result), "{result}");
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
        // Each case's calls stay inside one minute's share of the MCP rate limit.
        app.travel(1.minutes());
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

        // Filling the account exactly to its limit fits, and one byte more doesn't.
        if kept < CARD_BYTES {
            let fill = json!([{ "front": "a".repeat(CARD_BYTES - kept), "back": "" }]);
            let filled = try_call(&app, &token, "create_cards", json!({ "deck": "Deck", "cards": fill })).await;
            assert!(!refused(&filled), "{calls:?}: {filled}");
        }
        let over = try_call(
            &app,
            &token,
            "create_cards",
            json!({ "deck": "Deck", "cards": [{ "front": "a", "back": "" }] }),
        )
        .await;
        assert!(refused(&over), "{calls:?}: {over}");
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

const TUTOR_BYTES: usize = 120;

fn app_with_a_tutor_limit() -> Application {
    app::testing::configure()
        .with_envs([("MOST_TUTOR_BYTES_PER_LEARNER", "120")])
        .create()
}

/// One `tutor_state` save: a topic, maybe its notes, and some of its subskills with maybe notes.
#[derive(Clone, Debug)]
struct TutorSave {
    topic: usize,
    notes: Option<(char, usize)>,
    subskills: Vec<(usize, Option<(char, usize)>)>,
}

fn tutor_saves() -> impl Strategy<Value = Vec<TutorSave>> {
    let notes = || prop::option::of((prop::sample::select(vec!['a', 'é', '語']), 0usize..40));
    let save = (0usize..3, notes(), prop::collection::vec((0usize..4, notes()), 0..4)).prop_map(
        |(topic, notes, subskills)| TutorSave {
            topic,
            notes,
            subskills,
        },
    );

    prop::collection::vec(save, 1..12)
}

fn written((letter, length): (char, usize)) -> String {
    letter.to_string().repeat(length)
}

/// What a learner's topics hold in the model: each topic's notes, and each subskill's name and notes.
#[derive(Clone, Debug, Default, PartialEq)]
struct TutorModel {
    notes: std::collections::BTreeMap<usize, String>,
    subskills: std::collections::BTreeMap<(usize, usize), String>,
}

impl TutorModel {
    fn after(&self, save: &TutorSave) -> Self {
        let mut next = self.clone();

        // Empty notes are kept as written, and notes left out stay as they were.
        if let Some(notes) = save.notes {
            next.notes.insert(save.topic, written(notes));
        }
        for &(subskill, notes) in &save.subskills {
            let kept = next.subskills.entry((save.topic, subskill)).or_default();

            if let Some(notes) = notes {
                *kept = written(notes);
            }
        }

        next
    }

    fn bytes(&self) -> usize {
        let names: usize = self
            .subskills
            .keys()
            .map(|(_, subskill)| format!("S{subskill}").len())
            .sum();
        let notes: usize = self
            .notes
            .values()
            .chain(self.subskills.values())
            .map(String::len)
            .sum();

        names + notes
    }
}

async fn tutor_bytes_kept(user: &app::models::User) -> usize {
    let user_id = user.id;
    let bytes = laravel::db::query!(
        "SELECT (COALESCE((SELECT SUM(octet_length(notes)) FROM skill_maps WHERE user_id = {user_id}), 0)
               + COALESCE((SELECT SUM(octet_length(name) + COALESCE(octet_length(notes), 0))
                           FROM subskills WHERE user_id = {user_id}), 0))::int8"
    )
    .scalar::<i64>()
    .await
    .unwrap();

    bytes.unwrap_or(0) as usize
}

/// Whatever a learner saves, their topics hold notes and subskill names up to the server's limit
/// in bytes and no further, and a save that would go past it leaves everything as it was.
#[laravel::test(app = app_with_a_tutor_limit)]
async fn topics_hold_notes_up_to_the_servers_limit_in_bytes(app: Application) {
    for saves in samples(tutor_saves()) {
        app.travel(2.minutes());

        let (user, token) = learner().await;
        let mut model = TutorModel::default();

        for save in &saves {
            let mut arguments = json!({
                "topic": format!("T{}", save.topic),
                "subskills": save.subskills.iter().map(|&(subskill, notes)| match notes {
                    Some(notes) => json!({ "name": format!("S{subskill}"), "level": 1, "notes": written(notes), "new": true }),
                    None => json!({ "name": format!("S{subskill}"), "level": 1, "new": true }),
                }).collect::<Vec<_>>(),
                "target_level": 4,
            });
            if let Some(notes) = save.notes {
                arguments["notes"] = json!(written(notes));
            }

            let result = try_call(&app, &token, "tutor_state", arguments).await;
            let next = model.after(save);

            if next.bytes() <= TUTOR_BYTES {
                assert!(!refused(&result), "{saves:?} at {save:?}: {result}");
                model = next;
            } else {
                assert!(refused(&result), "{saves:?} at {save:?}: {result}");
                assert!(result.to_string().contains("120 bytes"), "{result}");
            }

            assert_eq!(tutor_bytes_kept(&user).await, model.bytes(), "{saves:?} at {save:?}");
        }

        // Filling the topics exactly to the limit fits, and one byte more doesn't.
        let save_notes = |topic: &str, notes: String| json!({ "topic": topic, "notes": notes, "target_level": 4 });
        if model.bytes() < TUTOR_BYTES {
            let fill = save_notes("Filled", "a".repeat(TUTOR_BYTES - model.bytes()));
            let filled = try_call(&app, &token, "tutor_state", fill).await;
            assert!(!refused(&filled), "{saves:?}: {filled}");
        }
        let over = try_call(&app, &token, "tutor_state", save_notes("Over", "a".to_owned())).await;
        assert!(refused(&over), "{saves:?}: {over}");
        assert_eq!(tutor_bytes_kept(&user).await, TUTOR_BYTES, "{saves:?}");
    }
}

/// Without the setting, a learner's topics hold what the other limits allow.
#[laravel::test]
async fn a_server_without_a_tutor_limit_keeps_longer_notes(app: Application) {
    let (user, token) = learner().await;

    call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "Rust", "notes": "n".repeat(5_000), "target_level": 4 }),
    )
    .await;

    assert_eq!(tutor_bytes_kept(&user).await, 5_000);
}

/// Two requests at once must not both count the day's reviews or feedback before either writes,
/// or both find a request id, a topic or a copied deck missing and then write it twice.
#[laravel::test(app = app_with_limits)]
async fn counted_and_first_time_writes_hold_the_learners_count(_app: Application) {
    use app::actions::{feedback, public_decks, reviews, tutor};
    use app::models::{CardSource, Deck, PublicDeck, SkillMap, User};
    use app::support::scheduling::Grade;

    let learner_with_a_card = async || {
        let user = User::factory().create().await.unwrap();
        let deck = create!(Deck {
            user_id: user.id,
            name: "Deck"
        })
        .await
        .unwrap();
        let card = create!(Card {
            deck_id: deck.id,
            user_id: user.id,
            front: "Q",
            back: "A"
        })
        .await
        .unwrap();

        (user, card)
    };

    let (reviewer, card) = learner_with_a_card().await;
    assert!(!holds_the_learners_count(&reviewer).await);
    reviews::record(&reviewer, card.id, Grade::Good, CardSource::Mcp)
        .await
        .unwrap();
    assert!(holds_the_learners_count(&reviewer).await);

    let (writer, _) = learner_with_a_card().await;
    feedback::send(&writer, "A note", None, Some(false)).await.unwrap();
    assert!(holds_the_learners_count(&writer).await);

    let (tutored, _) = learner_with_a_card().await;
    create!(SkillMap {
        user_id: tutored.id,
        topic: "Rust"
    })
    .await
    .unwrap();
    let progress = tutor::checked("Rust", tutor::Progress::default()).unwrap();
    tutor::save(&tutored, progress).await.unwrap();
    assert!(holds_the_learners_count(&tutored).await);

    let (copier, _) = learner_with_a_card().await;
    let public_deck = create!(PublicDeck {
        slug: "capitals",
        title: "Capitals",
        description: "Capital cities"
    })
    .await
    .unwrap();
    create!(Deck {
        user_id: copier.id,
        name: "Capitals",
        public_deck_id: public_deck.id
    })
    .await
    .unwrap();
    public_decks::add_to_account(&copier, &public_deck).await.unwrap();
    assert!(holds_the_learners_count(&copier).await);
}

/// A review sent with a request id holds the learner's count on any server, so the same id sent
/// twice at once is looked up by one request at a time.
#[laravel::test]
async fn a_review_with_a_request_id_holds_the_learners_count(_app: Application) {
    use app::actions::reviews::{self, RequestId};
    use app::models::{CardSource, Deck, User};
    use app::support::scheduling::Grade;

    let user = User::factory().create().await.unwrap();
    let deck = create!(Deck {
        user_id: user.id,
        name: "Deck"
    })
    .await
    .unwrap();
    let card = create!(Card {
        deck_id: deck.id,
        user_id: user.id,
        front: "Q",
        back: "A"
    })
    .await
    .unwrap();
    let request_id = RequestId::new("r1").unwrap();

    reviews::record_once(&user, card.id, Grade::Good, CardSource::Mcp, Some(&request_id))
        .await
        .unwrap();

    assert!(holds_the_learners_count(&user).await);
}
