//! Property-based tests of making cards: which notes are accepted, and what cards a note becomes.

mod common;

use app::actions::cards::{self, LONGEST_HTML, LONGEST_TEXT, MOST_CARDS_PER_BATCH, MOST_DELETIONS_PER_NOTE, NewCard};
use app::models::CardKind;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use proptest::prelude::*;
use serde_json::Value;

use common::{call, learner, refused, samples, try_call};

/// A length near one of the limits, or anywhere below them.
fn length_near(limit: usize) -> impl Strategy<Value = usize> {
    prop_oneof![0..=8usize, (limit - 2)..=(limit + 2), 0..=(limit + 2),]
}

/// Text of `length` characters, some of them several bytes long.
fn text(length: usize, letter: char) -> String {
    std::iter::repeat_n(letter, length).collect()
}

fn note() -> impl Strategy<Value = NewCard> {
    (
        prop::sample::select(vec![CardKind::Basic, CardKind::Reverse, CardKind::Cloze]),
        prop::sample::select(vec![" ", "a", "é", "語"]),
        length_near(LONGEST_TEXT),
        length_near(LONGEST_TEXT),
        prop::option::of(length_near(LONGEST_HTML)),
    )
        .prop_map(|(kind, letter, front, back, html)| {
            let letter = letter.chars().next().unwrap();

            NewCard {
                kind,
                front: text(front, letter),
                back: text(back, letter),
                html: html.map(|bytes| text(bytes, 'x')),
            }
        })
}

/// The rules as the tools describe them: a front that isn't blank, a back too for a reverse card,
/// front and back up to `LONGEST_TEXT` characters each, and custom HTML up to `LONGEST_HTML` bytes.
fn acceptable(note: &NewCard) -> bool {
    !note.front.trim().is_empty()
        && (note.kind != CardKind::Reverse || !note.back.trim().is_empty())
        && note.front.chars().count() <= LONGEST_TEXT
        && note.back.chars().count() <= LONGEST_TEXT
        && note.html.as_ref().is_none_or(|html| html.len() <= LONGEST_HTML)
}

#[test]
fn notes_are_accepted_exactly_when_they_follow_the_rules() {
    proptest!(ProptestConfig::with_cases(512), |(notes in prop::collection::vec(note(), 0..4))| {
        let expected = notes.iter().all(acceptable);

        prop_assert_eq!(cards::check(&notes).is_ok(), expected, "{:?}", notes.iter().map(|note| {
            (note.front.chars().count(), note.back.chars().count(), note.html.as_ref().map(String::len))
        }).collect::<Vec<_>>());
    });
}

/// A note as sent to `create_cards`, and the cards it should become, as `get_due_cards` shows them.
#[derive(Clone, Debug)]
struct Sent {
    note: Value,
    cards: Vec<Value>,
}

fn words() -> impl Strategy<Value = String> {
    "[a-z]{1,8}( [a-z]{1,8}){0,2}"
}

/// A cloze note as its text, its answer, and the question of each card it makes.
#[derive(Debug)]
struct Cloze {
    text: String,
    answer: String,
    questions: Vec<String>,
}

/// Cloze text around plain words. Some deletions are numbered from 1 and sometimes repeated.
/// Others carry a number no card can have, and stay in the text as written.
fn cloze_text() -> impl Strategy<Value = Cloze> {
    let uncounted = prop::sample::select(vec!["0", "00", "2147483648", "4294967295", "+1", "-1"]);
    let piece = prop_oneof![
        3 => Just(None),
        4 => (1i32..=3, words()).prop_map(|(index, answer)| Some((Ok(index), answer))),
        2 => (uncounted, words()).prop_map(|(number, answer)| Some((Err(number), answer))),
    ];

    prop::collection::vec((words(), piece), 1..5).prop_map(|parts| {
        let mut indexes: Vec<i32> = parts.iter().filter_map(|(_, piece)| piece.as_ref()?.0.ok()).collect();
        indexes.sort_unstable();
        indexes.dedup();

        // The text with the deletions of `hidden` behind `[...]` and the others shown, or as
        // written when `written` is set.
        let shown = |hidden: Option<i32>, written: bool| -> String {
            let mut text = String::new();

            for (plain, piece) in &parts {
                text.push_str(plain);
                text.push(' ');

                match piece {
                    Some((Ok(index), answer)) if written => text.push_str(&format!("{{{{c{index}::{answer}}}}} ")),
                    Some((Ok(index), _)) if Some(*index) == hidden => text.push_str("[...] "),
                    Some((Ok(_), answer)) => text.push_str(&format!("{answer} ")),
                    Some((Err(number), answer)) => text.push_str(&format!("{{{{c{number}::{answer}}}}} ")),
                    None => {}
                }
            }

            text.trim().to_owned()
        };

        Cloze {
            text: shown(None, true),
            answer: shown(None, false),
            questions: indexes.iter().map(|&index| shown(Some(index), false)).collect(),
        }
    })
}

fn card(kind: &str, question: &str, answer: &str, custom: bool) -> Value {
    json!({ "kind": kind, "question": question, "answer": answer, "has_custom_layout": custom })
}

fn sent() -> impl Strategy<Value = Sent> {
    let basic = (words(), words()).prop_map(|(front, back)| Sent {
        note: json!({ "front": format!("  {front} "), "back": back }),
        cards: vec![card("basic", &front, &back, false)],
    });
    let reverse = (words(), words()).prop_map(|(front, back)| Sent {
        note: json!({ "kind": "reverse", "front": front, "back": back }),
        cards: vec![
            card("basic", &front, &back, false),
            card("reverse", &back, &front, false),
        ],
    });
    let cloze = (cloze_text(), prop::option::of(words())).prop_map(|(cloze, extra)| {
        let back = extra.clone().unwrap_or_default();
        let answer = match &extra {
            Some(extra) => format!("{}\n\n{extra}", cloze.answer),
            None => cloze.answer.clone(),
        };
        let cards = if cloze.questions.is_empty() {
            vec![card("basic", &cloze.text, &back, false)]
        } else {
            cloze
                .questions
                .iter()
                .map(|question| card("cloze", question, &answer, false))
                .collect()
        };

        Sent {
            note: json!({ "kind": "cloze", "front": cloze.text, "back": back }),
            cards,
        }
    });
    let custom = (
        words(),
        words(),
        prop::option::of(prop_oneof!["  ", "<svg>[a-z]{1,8}</svg>"]),
    )
        .prop_map(|(front, back, html)| {
            let drawn = html.as_ref().is_some_and(|html| !html.trim().is_empty());
            let kind = if drawn { "custom" } else { "basic" };

            Sent {
                note: json!({ "kind": "custom", "front": front, "back": back, "html": html }),
                cards: vec![card(kind, &front, &back, drawn)],
            }
        });

    prop_oneof![basic, reverse, cloze, custom]
}

/// Checked notes count the cards they will become before any is made, by the same rule.
#[test]
fn checked_notes_count_the_cards_they_become() {
    proptest!(|(sent in prop::collection::vec(sent(), 1..6))| {
        let notes: Vec<NewCard> = sent.iter().map(|sent| serde_json::from_value(sent.note.clone()).unwrap()).collect();
        let cards: usize = sent.iter().map(|sent| sent.cards.len()).sum();

        prop_assert_eq!(cards::checked(notes).unwrap().cards(), cards);
    });
}

/// Notes sent in one call become cards in order, each kind expanding by its own rule, and each
/// deck lists only its own cards.
#[laravel::test]
async fn notes_become_the_cards_their_kind_promises(app: Application) {
    let decks = ["Spanish", "Chemistry"];
    let batches = prop::collection::vec((0..decks.len(), prop::collection::vec(sent(), 1..5)), 1..4);

    for (case, batches) in samples(batches).enumerate() {
        // Each case gets its own window of the MCP rate limit.
        app.travel_back();
        app.travel((case as i64).hours());

        let (_, token) = learner().await;
        let mut expected = vec![Vec::new(); decks.len()];

        for (deck, sent) in &batches {
            let notes: Vec<Value> = sent.iter().map(|sent| sent.note.clone()).collect();
            let cards: Vec<Value> = sent.iter().flat_map(|sent| sent.cards.clone()).collect();
            let created = call(
                &app,
                &token,
                "create_cards",
                json!({ "deck": decks[*deck], "cards": notes }),
            )
            .await;

            assert_eq!(created["created"], cards.len(), "{batches:#?}");
            expected[*deck].extend(cards);
        }

        for (deck, expected) in decks.iter().zip(&expected) {
            if expected.is_empty() {
                continue;
            }

            let due = call(&app, &token, "get_due_cards", json!({ "deck": deck, "limit": 50 })).await;
            let got: Vec<Value> = due["cards"]
                .as_array()
                .unwrap()
                .iter()
                .map(|card| {
                    json!({
                        "kind": card["kind"],
                        "question": card["question"],
                        "answer": card["answer"],
                        "has_custom_layout": card["has_custom_layout"],
                    })
                })
                .collect();

            assert_eq!(&got, expected, "deck {deck} after {batches:#?}");
        }
    }
}

fn note_of(kind: CardKind, front: String, back: String) -> NewCard {
    NewCard {
        kind,
        front,
        back,
        html: None,
    }
}

fn deletions(count: u32) -> String {
    (1..=count).map(|index| format!("{{{{c{index}::x}}}}")).collect()
}

/// A cloze note becomes a card per deletion, so a note has a deletion limit and a batch a card limit.
#[test]
fn notes_and_batches_may_make_up_to_their_card_limits() {
    let cloze = |count: usize| note_of(CardKind::Cloze, deletions(count as u32), String::new());
    let basic = |count: usize| vec![note_of(CardKind::Basic, "a".to_owned(), String::new()); count];
    let reverse = |count: usize| vec![note_of(CardKind::Reverse, "a".to_owned(), "b".to_owned()); count];

    assert!(cards::check(&[cloze(MOST_DELETIONS_PER_NOTE)]).is_ok());
    assert!(
        cards::check(&[cloze(MOST_DELETIONS_PER_NOTE + 1)])
            .unwrap_err()
            .contains("deletions")
    );

    assert!(cards::check(&basic(MOST_CARDS_PER_BATCH)).is_ok());
    assert!(
        cards::check(&basic(MOST_CARDS_PER_BATCH + 1))
            .unwrap_err()
            .contains("cards")
    );
    assert!(cards::check(&reverse(MOST_CARDS_PER_BATCH / 2)).is_ok());
    assert!(cards::check(&reverse(MOST_CARDS_PER_BATCH / 2 + 1)).is_err());

    let clozes = vec![cloze(MOST_DELETIONS_PER_NOTE); MOST_CARDS_PER_BATCH / MOST_DELETIONS_PER_NOTE];
    assert!(cards::check(&clozes).is_ok());
    assert!(cards::check(&[clozes, basic(1)].concat()).is_err());
}

/// A call over the batch's card limit makes no cards and no deck.
#[laravel::test]
async fn a_call_over_the_card_limit_is_refused_whole(app: Application) {
    let (user, token) = learner().await;
    let note = json!({ "kind": "cloze", "front": deletions(MOST_DELETIONS_PER_NOTE as u32) });
    let notes: Vec<Value> = std::iter::repeat_n(note, 100).collect();

    let result = try_call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "Spanish", "cards": notes }),
    )
    .await;

    assert!(refused(&result), "{result}");
    assert_eq!(user.decks().count().await.unwrap(), 0);
}
