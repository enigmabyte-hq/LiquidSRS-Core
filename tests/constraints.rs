//! Property-based tests of what the database itself takes: rows written past the application's
//! checks are kept exactly when they are within the same limits the application states.

mod common;

use app::actions::cards::{LONGEST_HTML, LONGEST_TEXT};
use app::actions::feedback::LONGEST_MESSAGE;
use app::models::{Card, CardState, Deck, Feedback, Review, SkillMap, User};
use laravel::db;
use laravel::model::create;
use laravel::testing::prelude::*;
use proptest::prelude::*;

use common::samples;

/// Whether the database kept what `write` wrote. A refused write is undone, so the next can run.
async fn kept<T>(write: impl AsyncFnOnce() -> laravel::Result<T>) -> bool {
    db::transaction(async |_| write().await).await.is_ok()
}

/// Lengths at and around a limit, in letters of one, two and three bytes.
fn text_near(limit: usize) -> impl Strategy<Value = (char, usize)> {
    (
        prop::sample::select(vec!['a', 'é', '語']),
        prop_oneof![Just(limit - 1), Just(limit), Just(limit + 1), Just(limit + 50)],
    )
}

fn text((letter, length): (char, usize)) -> String {
    letter.to_string().repeat(length)
}

#[laravel::test]
async fn a_card_holds_text_and_html_up_to_the_stated_lengths(_app: Application) {
    let user = User::factory().create().await.unwrap();
    let deck = create!(Deck {
        user: &user,
        name: "Deck"
    })
    .await
    .unwrap();
    let sides = (
        text_near(LONGEST_TEXT),
        text_near(LONGEST_TEXT),
        text_near(LONGEST_HTML),
    );

    for (front, back, html) in samples(sides) {
        let expected = front.1 <= LONGEST_TEXT && back.1 <= LONGEST_TEXT && html.1 * html.0.len_utf8() <= LONGEST_HTML;

        let was_kept = kept(async || {
            create!(Card {
                deck_id: deck.id,
                user_id: user.id,
                front: text(front),
                back: text(back),
                html: text(html),
            })
            .await
        })
        .await;

        assert_eq!(was_kept, expected, "{front:?} {back:?} {html:?}");
    }
}

#[laravel::test]
async fn reviews_and_card_states_hold_only_grades_and_counts_that_exist(_app: Application) {
    let user = User::factory().create().await.unwrap();
    let deck = create!(Deck {
        user: &user,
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

    for (grade, reps, lapses) in samples((-1i16..=6, -2i32..=3, -2i32..=3)) {
        // A learner's request ids are unique, and two cases may draw the same one.
        db::query!("DELETE FROM card_history").delete().await.unwrap();

        let review_kept = kept(async || {
            create!(Review {
                card_id: card.id,
                user_id: user.id,
                grade,
                reviewed_at: laravel::now(),
                elapsed_days: 0.0,
                scheduled_days: 1.0,
                stability: 1.0,
                difficulty: 5.0,
            })
            .await
        })
        .await;
        assert_eq!(review_kept, (1..=4).contains(&grade), "grade {grade}");

        let state_kept = kept(async || {
            let state = create!(CardState {
                card_id: card.id,
                user_id: user.id,
                due_at: laravel::now(),
                reps,
                lapses,
            })
            .await?;

            state.delete().await
        })
        .await;
        assert_eq!(state_kept, reps >= 0 && lapses >= 0, "reps {reps}, lapses {lapses}");
    }
}

#[laravel::test]
async fn topics_and_feedback_hold_only_what_the_tools_would_send(_app: Application) {
    let user = User::factory().create().await.unwrap();

    for (index, (target_level, message)) in samples((-1i16..=7, text_near(LONGEST_MESSAGE))).enumerate() {
        let topic_kept = kept(async || {
            create!(SkillMap {
                user_id: user.id,
                topic: format!("Topic {index}"),
                target_level,
            })
            .await
        })
        .await;
        assert_eq!(topic_kept, (0..=5).contains(&target_level), "target {target_level}");

        let feedback_kept = kept(async || {
            create!(Feedback {
                user_id: user.id,
                message: text(message),
            })
            .await
        })
        .await;
        assert_eq!(feedback_kept, message.1 <= LONGEST_MESSAGE, "{message:?}");
    }
}

/// Names, descriptions, notes and request ids written straight to the models are kept exactly
/// when they are within the lengths the actions state.
#[laravel::test]
async fn names_and_notes_hold_only_what_the_actions_would_write(_app: Application) {
    use app::actions::decks::LONGEST_DESCRIPTION;
    use app::actions::reviews::RequestId;
    use app::models::{ApiToken, Concept, Subskill};
    use app::support::names::Name;

    let user = User::factory().create().await.unwrap();
    let deck = create!(Deck {
        user: &user,
        name: "Deck"
    })
    .await
    .unwrap();
    let card = create!(Card {
        deck_id: deck.id,
        user_id: user.id,
        front: "front",
        back: "back",
    })
    .await
    .unwrap();
    let topic = create!(SkillMap {
        user_id: user.id,
        topic: "Rust"
    })
    .await
    .unwrap();
    let lengths = (
        text_near(Name::LONGEST),
        text_near(LONGEST_DESCRIPTION),
        text_near(LONGEST_TEXT),
        text_near(RequestId::LONGEST),
    );

    for (case, (name, description, notes, request_id)) in samples(lengths).enumerate() {
        let name_fits = name.1 <= Name::LONGEST;
        let notes_fit = notes.1 <= LONGEST_TEXT;

        // A deck's name may also carry the tutor's prefix.
        let deck_name = format!("{case} {}", text(name));
        let deck_kept = kept(async || {
            create!(Deck {
                user: &user,
                name: deck_name.clone(),
                description: text(description),
            })
            .await
        })
        .await;
        assert_eq!(
            deck_kept,
            deck_name.chars().count() <= Name::LONGEST + 7 && description.1 <= LONGEST_DESCRIPTION,
            "deck {name:?} {description:?}"
        );

        let token_kept = kept(async || {
            create!(ApiToken {
                user_id: user.id,
                name: text(name),
                token_hash: ApiToken::hash(&format!("token {case}")),
            })
            .await
        })
        .await;
        assert_eq!(token_kept, name_fits, "token {name:?}");

        let concept_kept = kept(async || {
            create!(Concept {
                user_id: user.id,
                name: text(name),
                key: format!("concept {case}"),
            })
            .await
        })
        .await;
        assert_eq!(concept_kept, name_fits, "concept {name:?}");

        let subskill_kept = kept(async || {
            create!(Subskill {
                user_id: user.id,
                skill_map_id: topic.id,
                name: text(name),
                key: format!("subskill {case}"),
                notes: text(notes),
            })
            .await
        })
        .await;
        assert_eq!(subskill_kept, name_fits && notes_fit, "subskill {name:?} {notes:?}");

        let first = topic.id;
        db::query!("DELETE FROM skill_maps WHERE id <> {first}")
            .delete()
            .await
            .unwrap();

        let topic_kept = kept(async || {
            create!(SkillMap {
                user_id: user.id,
                topic: text(name),
                notes: text(notes),
            })
            .await
        })
        .await;
        assert_eq!(topic_kept, name_fits && notes_fit, "topic {name:?} {notes:?}");

        // A learner's request ids are unique, and two cases may draw the same one.
        db::query!("DELETE FROM card_history").delete().await.unwrap();

        let review_kept = kept(async || {
            create!(Review {
                card_id: card.id,
                user_id: user.id,
                grade: 3,
                reviewed_at: laravel::now(),
                elapsed_days: 0.0,
                scheduled_days: 1.0,
                stability: 1.0,
                difficulty: 5.0,
                request_id: text(request_id),
            })
            .await
        })
        .await;
        assert_eq!(review_kept, request_id.1 <= RequestId::LONGEST, "review {request_id:?}");
    }

    for (name, fits) in [("", false), ("a", true)] {
        let was_kept = kept(async || {
            create!(Deck {
                user: &user,
                name: name
            })
            .await
        })
        .await;
        assert_eq!(was_kept, fits, "a deck named {name:?}");
    }
}

/// Text of the given length that differs from case to case, for columns that hold each value once.
fn numbered(case: usize, (letter, length): (char, usize)) -> String {
    let number = format!("{case:04}");

    format!("{number}{}", letter.to_string().repeat(length - number.len()))
}

/// A card's level within its subskill, a feedback note's context and the keys names are matched
/// by are kept exactly when they are what the actions would write.
#[laravel::test]
async fn levels_contexts_and_keys_hold_only_what_the_actions_would_write(_app: Application) {
    use app::actions::feedback::LARGEST_CONTEXT;
    use app::models::{Concept, Subskill};
    use app::support::names::Name;

    let user = User::factory().create().await.unwrap();
    let deck = create!(Deck {
        user: &user,
        name: "Deck"
    })
    .await
    .unwrap();
    let topic = create!(SkillMap {
        user_id: user.id,
        topic: "Rust"
    })
    .await
    .unwrap();
    let values = (
        -1i16..=7,
        prop_oneof![
            Just(10usize),
            Just(LARGEST_CONTEXT),
            Just(2 * LARGEST_CONTEXT + 1),
            Just(10 * LARGEST_CONTEXT)
        ],
        text_near(Name::LONGEST),
    );

    for (case, (level, context_bytes, key)) in samples(values).enumerate() {
        let card_kept = kept(async || {
            create!(Card {
                deck_id: deck.id,
                user_id: user.id,
                front: "front",
                back: "back",
                level,
            })
            .await
        })
        .await;
        assert_eq!(card_kept, (1..=5).contains(&level), "level {level}");

        // The database measures the context as it prints it, with spaces the action's count
        // leaves out, so it takes up to twice the action's limit.
        let context = serde_json::json!({ "where": "a".repeat(context_bytes) });
        let feedback_kept = kept(async || {
            create!(Feedback {
                user_id: user.id,
                message: "A note",
                context,
            })
            .await
        })
        .await;
        assert_eq!(
            feedback_kept,
            context_bytes <= LARGEST_CONTEXT,
            "context of {context_bytes} bytes"
        );

        let key_fits = key.1 <= Name::LONGEST;
        let subskill_kept = kept(async || {
            create!(Subskill {
                user_id: user.id,
                skill_map_id: topic.id,
                name: format!("Subskill {case}"),
                key: numbered(case, key),
            })
            .await
        })
        .await;
        let concept_kept = kept(async || {
            create!(Concept {
                user_id: user.id,
                name: format!("Concept {case}"),
                key: numbered(case, key),
            })
            .await
        })
        .await;
        assert_eq!(subskill_kept, key_fits, "{key:?}");
        assert_eq!(concept_kept, key_fits, "{key:?}");
    }
}
