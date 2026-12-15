//! Property-based tests of the MCP tools' input limits. Each case starts from a random call that
//! is within every limit, pushes one input to just inside or just past its limit, and checks the
//! tool against an oracle that states the limits as the tools document them.

use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use proptest::prelude::*;
use serde_json::Value;

use app::actions::{
    decks::MOST_DECKS,
    tutor::{MOST_SKILL_MAPS, MOST_SUBSKILLS},
};
use app::models::{Deck, SkillMap};
use laravel::model::create;

use crate::common::{call, learner, refused, samples, try_call};

const MOST_PER_CALL: usize = 100;
const LONGEST_NAME: usize = 120;
const LONGEST_TEXT: usize = 10_000;

/// Letters of one, two and three bytes, so a limit in characters can't pass for one in bytes.
fn letter() -> impl Strategy<Value = char> {
    prop::sample::select(vec!['a', 'é', '語'])
}

fn text(length: usize, letter: char) -> String {
    std::iter::repeat_n(letter, length).collect()
}

fn name() -> impl Strategy<Value = String> {
    (1usize..=24, letter()).prop_map(|(length, letter)| text(length, letter))
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

#[derive(Clone, Debug)]
struct Subskill {
    name: String,
    level: u8,
    notes: Option<String>,
}

#[derive(Clone, Debug)]
struct Call {
    deck: String,
    cards: Vec<(String, String)>,
    reviews: usize,
    notes: Option<String>,
    subskills: Vec<Subskill>,
}

impl Call {
    fn cards(&self) -> Value {
        self.cards
            .iter()
            .map(|(front, back)| json!({ "front": front, "back": back }))
            .collect()
    }

    fn subskills(&self) -> Value {
        self.subskills
            .iter()
            .map(|subskill| json!({ "name": subskill.name, "level": subskill.level, "notes": subskill.notes, "new": true }))
            .collect()
    }

    fn cards_are_valid(&self) -> bool {
        self.cards.iter().all(|(front, back)| {
            !front.trim().is_empty() && chars(front) <= LONGEST_TEXT && chars(back) <= LONGEST_TEXT
        })
    }

    fn create_cards_accepts(&self) -> bool {
        !self.deck.trim().is_empty()
            && (1..=MOST_PER_CALL).contains(&self.cards.len())
            && chars(&self.deck) <= LONGEST_NAME
            && self.cards_are_valid()
    }

    fn record_reviews_accepts(&self) -> bool {
        (1..=MOST_PER_CALL).contains(&self.reviews)
    }

    fn tutor_state_accepts(&self) -> bool {
        let short = |notes: &Option<String>| notes.as_deref().is_none_or(|notes| chars(notes) <= LONGEST_TEXT);

        self.cards.len() <= MOST_PER_CALL
            && self.subskills.len() <= MOST_PER_CALL
            && self.cards_are_valid()
            && chars(self.deck.trim()) <= LONGEST_NAME
            && short(&self.notes)
            && self.subskills.iter().all(|subskill| {
                !subskill.name.trim().is_empty() && chars(&subskill.name) <= LONGEST_NAME && short(&subskill.notes)
            })
    }
}

fn valid_call() -> impl Strategy<Value = Call> {
    let subskill =
        (name(), 0u8..=5, prop::option::of(name())).prop_map(|(name, level, notes)| Subskill { name, level, notes });

    (
        name(),
        prop::collection::vec((name(), name()), 1..4),
        1usize..=5,
        prop::option::of(name()),
        prop::collection::vec(subskill, 0..4),
    )
        .prop_map(|(deck, cards, reviews, notes, subskills)| Call {
            deck,
            cards,
            reviews,
            notes,
            subskills,
        })
}

/// One input pushed to an edge: to its limit, one past it, or to nothing at all.
#[derive(Clone, Copy, Debug)]
enum Edge {
    DeckName(usize),
    BlankDeckName,
    CardCount(usize),
    CardFront(usize),
    CardBack(usize),
    BlankFront,
    ReviewCount(usize),
    Notes(usize),
    SubskillCount(usize),
    SubskillName(usize),
    BlankSubskillName,
    SubskillNotes(usize),
}

fn edges() -> Vec<Edge> {
    let mut edges = vec![Edge::BlankDeckName, Edge::BlankFront, Edge::BlankSubskillName];

    for around in [0, 1] {
        edges.extend([
            Edge::DeckName(LONGEST_NAME + around),
            Edge::CardCount(MOST_PER_CALL + around),
            Edge::CardFront(LONGEST_TEXT + around),
            Edge::CardBack(LONGEST_TEXT + around),
            Edge::ReviewCount(MOST_PER_CALL + around),
            Edge::Notes(LONGEST_TEXT + around),
            Edge::SubskillCount(MOST_PER_CALL + around),
            Edge::SubskillName(LONGEST_NAME + around),
            Edge::SubskillNotes(LONGEST_TEXT + around),
        ]);
    }

    edges.extend([Edge::CardCount(0), Edge::ReviewCount(0)]);
    edges
}

/// The call's first card, after adding one if an earlier edge left none.
fn first_card(call: &mut Call) -> &mut (String, String) {
    if call.cards.is_empty() {
        call.cards.push(("front".to_owned(), "back".to_owned()));
    }

    &mut call.cards[0]
}

fn pushed(mut call: Call, edge: Edge, letter: char) -> Call {
    let first_subskill = |call: &mut Call| {
        if call.subskills.is_empty() {
            call.subskills.push(Subskill {
                name: "recall".to_owned(),
                level: 1,
                notes: None,
            });
        }
    };

    match edge {
        Edge::DeckName(length) => call.deck = text(length, letter),
        Edge::BlankDeckName => call.deck = "   ".to_owned(),
        Edge::CardCount(count) => call.cards.resize(count, ("front".to_owned(), "back".to_owned())),
        Edge::CardFront(length) => first_card(&mut call).0 = text(length, letter),
        Edge::CardBack(length) => first_card(&mut call).1 = text(length, letter),
        Edge::BlankFront => first_card(&mut call).0 = " ".to_owned(),
        Edge::ReviewCount(count) => call.reviews = count,
        Edge::Notes(length) => call.notes = Some(text(length, letter)),
        Edge::SubskillCount(count) => {
            call.subskills = (0..count)
                .map(|index| Subskill {
                    name: format!("subskill {index}"),
                    level: 2,
                    notes: None,
                })
                .collect();
        }
        Edge::SubskillName(length) => {
            first_subskill(&mut call);
            call.subskills[0].name = text(length, letter);
        }
        Edge::BlankSubskillName => {
            first_subskill(&mut call);
            call.subskills[0].name = "  ".to_owned();
        }
        Edge::SubskillNotes(length) => {
            first_subskill(&mut call);
            call.subskills[0].notes = Some(text(length, letter));
        }
    }

    call
}

async fn check(app: &Application, token: &str, call: &Call, edge: Edge) {
    let created = try_call(
        app,
        token,
        "create_cards",
        json!({ "deck": call.deck, "cards": call.cards() }),
    )
    .await;
    assert_eq!(
        !refused(&created),
        call.create_cards_accepts(),
        "create_cards with {edge:?}: {created}"
    );

    let reviews: Vec<Value> = (0..call.reviews)
        .map(|index| json!({ "card_id": 1_000_000_000 + index as u64, "grade": "good" }))
        .collect();
    let recorded = try_call(app, token, "record_reviews", json!({ "reviews": reviews })).await;
    assert_eq!(
        !refused(&recorded),
        call.record_reviews_accepts(),
        "record_reviews with {edge:?}: {recorded}"
    );

    let saved = try_call(
        app,
        token,
        "tutor_state",
        json!({
            "topic": call.deck,
            "notes": call.notes,
            "target_level": 4,
            "subskills": call.subskills(),
            "cards": call.cards(),
        }),
    )
    .await;
    let blank_topic = call.deck.trim().is_empty();
    assert_eq!(
        !refused(&saved),
        blank_topic || call.tutor_state_accepts(),
        "tutor_state with {edge:?}: {saved}"
    );
}

#[laravel::test]
async fn each_tool_takes_inputs_up_to_its_limits_and_no_further(app: Application) {
    let (_, token) = learner().await;
    let inputs = (valid_call(), letter());

    for (call, letter) in samples(inputs).take(4) {
        for edge in edges() {
            // Three calls per edge stay well inside each minute's share of the MCP rate limit.
            app.travel(1.minutes());

            check(&app, &token, &pushed(call.clone(), edge, letter), edge).await;
        }
    }
}

#[laravel::test]
async fn random_calls_are_accepted_exactly_when_the_oracle_says(app: Application) {
    let (_, token) = learner().await;
    let edge = prop::sample::select(edges());
    let inputs = (valid_call(), letter(), prop::collection::vec(edge, 0..3));

    for (call, letter, edges) in samples(inputs) {
        app.travel(1.minutes());

        let call = edges.iter().fold(call, |call, &edge| pushed(call, edge, letter));
        check(
            &app,
            &token,
            &call,
            edges.first().copied().unwrap_or(Edge::CardCount(1)),
        )
        .await;
    }
}

#[laravel::test]
async fn a_learner_may_keep_up_to_a_thousand_decks(app: Application) {
    let (user, token) = learner().await;

    for index in 0..MOST_DECKS {
        create!(Deck {
            user: &user,
            name: format!("Deck {index}")
        })
        .await
        .unwrap();
    }

    let card = json!([{ "front": "front", "back": "back" }]);
    let new_deck = try_call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "One more", "cards": card }),
    )
    .await;
    assert!(refused(&new_deck), "{new_deck}");
    assert!(new_deck.to_string().contains("up to 1000 decks"), "{new_deck}");

    call(&app, &token, "create_cards", json!({ "deck": "Deck 0", "cards": card })).await;
}

#[laravel::test]
async fn a_learner_may_keep_up_to_a_thousand_tutoring_topics(app: Application) {
    let (user, token) = learner().await;

    for index in 0..MOST_SKILL_MAPS {
        create!(SkillMap {
            user: &user,
            topic: format!("Topic {index}")
        })
        .await
        .unwrap();
    }

    let save = |topic: &str| json!({ "topic": topic, "notes": "Covered the basics." });
    let new_topic = try_call(&app, &token, "tutor_state", save("One more")).await;
    assert!(refused(&new_topic), "{new_topic}");
    assert_eq!(SkillMap::query().count().await.unwrap(), MOST_SKILL_MAPS);

    call(&app, &token, "tutor_state", save("Topic 0")).await;
}

#[laravel::test]
async fn a_topic_may_hold_up_to_two_hundred_subskills(app: Application) {
    let (_, token) = learner().await;
    let subskills = |from: usize, count: usize| -> Value {
        (from..from + count)
            .map(|index| json!({ "name": format!("Subskill {index}"), "level": 1, "new": true }))
            .collect()
    };

    call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "Rust", "subskills": subskills(0, 100) }),
    )
    .await;
    call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "Rust", "subskills": subskills(100, MOST_SUBSKILLS - 100) }),
    )
    .await;

    let one_more = try_call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "Rust", "subskills": subskills(MOST_SUBSKILLS, 1) }),
    )
    .await;
    assert!(refused(&one_more), "{one_more}");

    let known = call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "Rust", "subskills": subskills(0, 1) }),
    )
    .await;
    assert_eq!(
        known["skill_map"]["subskills"].as_array().unwrap().len(),
        MOST_SUBSKILLS
    );
}

#[laravel::test]
async fn a_search_may_be_up_to_five_hundred_characters(app: Application) {
    let (_, token) = learner().await;

    let longest = try_call(&app, &token, "search_cards", json!({ "query": text(500, '語') })).await;
    assert!(!refused(&longest), "{longest}");

    let too_long = try_call(&app, &token, "search_cards", json!({ "query": text(501, 'a') })).await;
    assert!(refused(&too_long), "{too_long}");
}

fn app_with_a_card_limit() -> Application {
    app::testing::configure()
        .with_envs([("MOST_CARDS_PER_LEARNER", "3")])
        .create()
}

#[laravel::test(app = app_with_a_card_limit)]
async fn a_learner_keeps_no_more_cards_than_the_server_allows(app: Application) {
    let (user, token) = learner().await;
    let cards = |count: usize| -> Value {
        (0..count)
            .map(|index| json!({ "front": format!("Card {index}") }))
            .collect()
    };

    call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "Spanish", "cards": cards(2) }),
    )
    .await;

    let too_many = try_call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "Spanish", "cards": cards(2) }),
    )
    .await;
    assert!(refused(&too_many), "{too_many}");
    assert!(too_many.to_string().contains("up to 3 cards"), "{too_many}");

    call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "Spanish", "cards": cards(1) }),
    )
    .await;
    assert_eq!(
        app::models::Card::query()
            .filter(app::models::Card::user_id.eq(user.id))
            .count()
            .await
            .unwrap(),
        3
    );
}
