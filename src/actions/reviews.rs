use std::num::NonZeroU64;

use laravel::db;
use laravel::model::{create, update};
use laravel::time::{SignedDuration, Timestamp, Unit};
use serde::Serialize;

use crate::actions::refusals::{Limit, over};
use crate::models::{Card, CardSource, CardState, Review, User};
use crate::support::scheduling::{self, Grade};
use crate::support::{counts, limits};

const SECONDS_PER_DAY: f64 = 86_400.0;

#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct Recorded {
    pub card_id: u64,
    pub grade: Grade,
    pub due_at: Timestamp,
    pub interval_days: f64,
    pub stability: f64,
    pub difficulty: f64,
}

/// What a client sends with a review so that sending it again records it once: any text of one
/// to [`RequestId::LONGEST`] characters, with the space around it trimmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestId(String);

impl RequestId {
    pub const LONGEST: usize = 100;

    /// `None` for text that is empty or too long.
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();

        (!text.is_empty() && text.chars().count() <= Self::LONGEST).then(|| Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Grade one of the user's cards, wherever the review happened. Returns `None` for a card that
/// isn't theirs.
pub async fn record(user: &User, card_id: u64, grade: Grade, source: CardSource) -> laravel::Result<Option<Recorded>> {
    record_once(user, card_id, grade, source, None).await
}

/// Like [`record`], but a review sent again with the same `request_id` returns the first one
/// instead of grading the card twice.
pub async fn record_once(
    user: &User,
    card_id: u64,
    grade: Grade,
    source: CardSource,
    request_id: Option<&RequestId>,
) -> laravel::Result<Option<Recorded>> {
    let most_today = limits::of(user.id).await?.most_reviews_per_day.map(NonZeroU64::get);

    db::transaction(async |_| {
        // Two requests at once would both count the day's reviews, or both find a request id
        // unused, before either wrote.
        if most_today.is_some() || request_id.is_some() {
            counts::hold(user.id).await?;
        }

        if let Some(request_id) = request_id
            && let Some(earlier) = Review::query()
                .filter(Review::user_id.eq(user.id) & Review::request_id.eq(request_id.as_str()))
                .first()
                .await?
        {
            return recorded_earlier(&earlier).await;
        }

        let owned = Card::query()
            .filter(Card::id.eq(card_id) & Card::user_id.eq(user.id))
            .exists()
            .await?;

        if !owned {
            return Ok(None);
        }

        if let Some(most) = most_today {
            let today = Review::query()
                .filter(Review::user_id.eq(user.id) & Review::reviewed_at.ge(laravel::now().start_of_day()?))
                .count()
                .await?;

            if today >= most {
                return Err(over(
                    Limit::ReviewsPerDay,
                    format!("A learner may record up to {most} reviews a day. Record the rest tomorrow."),
                ));
            }
        }

        // Kept to the database's precision, so a retried request answers exactly as the first did.
        let now = laravel::now().timestamp().round(Unit::Microsecond)?;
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
        let elapsed_days = state.elapsed_days();
        let outcome = scheduling::schedule(memory, elapsed_days, grade)?;
        let due_at = due_after(now, outcome.interval_days)?;
        let lapsed = i32::from(memory.is_some() && grade == Grade::Again);

        update!(state {
            due_at,
            stability: outcome.memory.stability,
            difficulty: outcome.memory.difficulty,
            stability_fast: outcome.memory.stability_fast,
            reps: state.reps.saturating_add(1),
            lapses: state.lapses.saturating_add(lapsed),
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
            request_id: request_id.map(|id| id.as_str().to_owned()),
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

async fn recorded_earlier(review: &Review) -> laravel::Result<Option<Recorded>> {
    let Some(grade) = Grade::from_number(review.grade) else {
        return Ok(None);
    };

    Ok(Some(Recorded {
        card_id: review.card_id,
        grade,
        due_at: due_after(review.reviewed_at, review.scheduled_days)?,
        interval_days: review.scheduled_days,
        stability: review.stability,
        difficulty: review.difficulty,
    }))
}

fn due_after(reviewed_at: Timestamp, interval_days: f64) -> laravel::Result<Timestamp> {
    reviewed_at
        .checked_add(SignedDuration::from_secs_f64(interval_days * SECONDS_PER_DAY))
        .map_err(|error| laravel::Error::msg(format!("the next review date is out of range: {error}")))
}
