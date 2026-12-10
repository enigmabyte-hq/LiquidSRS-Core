use std::sync::LazyLock;

use fsrs::{FSRS, MemoryState};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const DESIRED_RETENTION: f32 = 0.9;

const MINIMUM_INTERVAL_DAYS: f64 = 1.0 / 1440.0;

static SCHEDULER: LazyLock<FSRS> = LazyLock::new(FSRS::default);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Grade {
    Again,
    Hard,
    Good,
    Easy,
}

impl Grade {
    pub fn from_number(number: i16) -> Option<Self> {
        match number {
            1 => Some(Self::Again),
            2 => Some(Self::Hard),
            3 => Some(Self::Good),
            4 => Some(Self::Easy),
            _ => None,
        }
    }

    pub fn number(self) -> i16 {
        match self {
            Self::Again => 1,
            Self::Hard => 2,
            Self::Good => 3,
            Self::Easy => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Memory {
    pub stability: f64,
    pub difficulty: f64,
    pub stability_fast: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Outcome {
    pub memory: Memory,
    pub interval_days: f64,
    pub retrievability: Option<f64>,
}

/// How long each grade would put a card away for, in days.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Intervals {
    pub again: f64,
    pub hard: f64,
    pub good: f64,
    pub easy: f64,
}

pub fn intervals(memory: Option<Memory>, elapsed_days: f64) -> laravel::Result<Intervals> {
    let interval = |grade| schedule(memory, elapsed_days, grade).map(|outcome| outcome.interval_days);

    Ok(Intervals {
        again: interval(Grade::Again)?,
        hard: interval(Grade::Hard)?,
        good: interval(Grade::Good)?,
        easy: interval(Grade::Easy)?,
    })
}

#[expect(clippy::cast_possible_truncation, reason = "FSRS works in f32")]
pub fn schedule(memory: Option<Memory>, elapsed_days: f64, grade: Grade) -> laravel::Result<Outcome> {
    let previous = memory.map(|memory| MemoryState {
        stability: memory.stability as f32,
        difficulty: memory.difficulty as f32,
        stability_fast: memory.stability_fast as f32,
    });
    let elapsed_days = elapsed_days.max(0.0) as f32;

    let next = SCHEDULER
        .next_states_with_elapsed_days(previous, DESIRED_RETENTION, elapsed_days)
        .map_err(|error| laravel::Error::msg(format!("FSRS could not schedule the card: {error}")))?;

    let state = match grade {
        Grade::Again => next.again,
        Grade::Hard => next.hard,
        Grade::Good => next.good,
        Grade::Easy => next.easy,
    };

    Ok(Outcome {
        memory: Memory {
            stability: f64::from(state.memory.stability),
            difficulty: f64::from(state.memory.difficulty),
            stability_fast: f64::from(state.memory.stability_fast),
        },
        interval_days: f64::from(state.interval).max(MINIMUM_INTERVAL_DAYS),
        retrievability: previous.map(|previous| f64::from(SCHEDULER.current_retrievability(previous, elapsed_days))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_card_gets_longer_intervals_for_better_grades() {
        let again = schedule(None, 0.0, Grade::Again).unwrap();
        let good = schedule(None, 0.0, Grade::Good).unwrap();
        let easy = schedule(None, 0.0, Grade::Easy).unwrap();

        assert!(again.interval_days < good.interval_days);
        assert!(good.interval_days < easy.interval_days);
        assert!(again.retrievability.is_none());
    }

    #[test]
    fn a_remembered_card_grows_more_stable() {
        let first = schedule(None, 0.0, Grade::Good).unwrap();
        let second = schedule(Some(first.memory), first.interval_days, Grade::Good).unwrap();

        assert!(second.memory.stability > first.memory.stability);
        assert!(second.interval_days > first.interval_days);
        assert!(
            second
                .retrievability
                .is_some_and(|recall| recall > 0.5 && recall <= 1.0)
        );
    }

    #[test]
    fn a_forgotten_card_comes_back_within_a_day() {
        let first = schedule(None, 0.0, Grade::Good).unwrap();
        let lapse = schedule(Some(first.memory), first.interval_days, Grade::Again).unwrap();

        assert!(lapse.interval_days < 1.0);
        assert!(lapse.interval_days >= MINIMUM_INTERVAL_DAYS);
    }

    fn grade() -> impl proptest::strategy::Strategy<Value = Grade> {
        proptest::sample::select(vec![Grade::Again, Grade::Hard, Grade::Good, Grade::Easy])
    }

    proptest::proptest! {
        /// The previews on a due card are what grading it would schedule, and a better grade
        /// never puts a card away for less time.
        #[test]
        fn previews_match_grading_and_rise_with_the_grade(
            history in proptest::collection::vec((grade(), 0.0f64..400.0), 0..6),
            elapsed_days in 0.0f64..400.0,
        ) {
            let mut memory = None;
            for (grade, waited) in history {
                memory = Some(schedule(memory, waited, grade).unwrap().memory);
            }

            let previews = intervals(memory, elapsed_days).unwrap();
            let days = [previews.again, previews.hard, previews.good, previews.easy];

            for (grade, previewed) in [Grade::Again, Grade::Hard, Grade::Good, Grade::Easy].into_iter().zip(days) {
                proptest::prop_assert_eq!(previewed, schedule(memory, elapsed_days, grade).unwrap().interval_days);
            }
            proptest::prop_assert!(days.windows(2).all(|pair| pair[0] <= pair[1]), "{days:?}");
        }
    }
}
