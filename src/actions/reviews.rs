use laravel::db;
use laravel::model::{create, update};
use laravel::time::{SignedDuration, Timestamp};
use serde::Serialize;

use crate::models::{Card, CardSource, CardState, Review, User};
use crate::support::scheduling::{self, Grade};

const SECONDS_PER_DAY: f64 = 86_400.0;

#[derive(Clone, Debug, Serialize)]
pub struct Recorded {
    pub card_id: u64,
    pub grade: Grade,
    pub due_at: Timestamp,
    pub interval_days: f64,
    pub stability: f64,
    pub difficulty: f64,
}

/// Grade one of the user's cards, wherever the review happened. Returns `None` for a card that
/// isn't theirs.
pub async fn record(user: &User, card_id: u64, grade: Grade, source: CardSource) -> laravel::Result<Option<Recorded>> {
    db::transaction(async |_| {
        let owned = Card::query()
            .filter(Card::id.eq(card_id) & Card::user_id.eq(user.id))
            .exists()
            .await?;

        if !owned {
            return Ok(None);
        }

        let now = laravel::now().timestamp();
        let mut state = CardState::query()
            .filter(CardState::card_id.eq(card_id))
            .lock_for_update()
            .first()
            .await?;

        if state.is_none() {
            state = Some(
                create!(CardState {
                    card_id,
                    user_id: user.id,
                    due_at: now
                })
                .await?,
            );
        }

        let Some(mut state) = state else {
            return Ok(None);
        };

        let memory = state.memory();
        let elapsed_days = state.last_reviewed_at.map_or(0.0, |last| {
            now.duration_since(last).as_secs_f64().max(0.0) / SECONDS_PER_DAY
        });
        let outcome = scheduling::schedule(memory, elapsed_days, grade)?;
        let due_at = now
            .checked_add(SignedDuration::from_secs_f64(outcome.interval_days * SECONDS_PER_DAY))
            .map_err(|error| laravel::Error::msg(format!("the next review date is out of range: {error}")))?;
        let lapsed = i32::from(memory.is_some() && grade == Grade::Again);

        update!(state {
            due_at,
            stability: outcome.memory.stability,
            difficulty: outcome.memory.difficulty,
            stability_fast: outcome.memory.stability_fast,
            reps: state.reps + 1,
            lapses: state.lapses + lapsed,
            last_reviewed_at: now,
        })
        .await?;

        create!(Review {
            card_id,
            user_id: user.id,
            grade: grade.number(),
            source,
            reviewed_at: now,
            elapsed_days,
            scheduled_days: outcome.interval_days,
            stability: outcome.memory.stability,
            difficulty: outcome.memory.difficulty,
            retrievability: outcome.retrievability,
        })
        .await?;

        Ok(Some(Recorded {
            card_id,
            grade,
            due_at,
            interval_days: outcome.interval_days,
            stability: outcome.memory.stability,
            difficulty: outcome.memory.difficulty,
        }))
    })
    .await
}
