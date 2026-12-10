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
