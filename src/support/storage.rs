//! How much a learner stores: the size of every row they own, in every table that is theirs.
//!
//! Measuring reads all of a learner's rows, so a measurement under the limit is trusted for a
//! few minutes. A learner can go past the limit by what they add in that time, and no further.
//! One over the limit is measured again each time, so deleting makes room at once.

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::sync::Mutex;

use laravel::db;
use laravel::time::Timestamp;

use crate::actions::refusals::{Limit, over};
use crate::support::limits;

/// How long a measurement under the limit is trusted, in seconds.
const TRUSTED_FOR: i64 = 300;

/// When each learner was last measured under their limit. One per application, in its memory:
/// each server process measures for itself.
#[derive(Default)]
pub(crate) struct Measured(Mutex<HashMap<u64, Timestamp>>);

/// The bytes the learner's rows hold now.
pub async fn used(user_id: u64) -> laravel::Result<u64> {
    let learner = i64::try_from(user_id).map_err(|_| laravel::Error::msg("the learner's id is out of range"))?;
    let bytes = db::query!("SELECT learner_storage_bytes({learner})")
        .scalar::<i64>()
        .await?;

    Ok(bytes.unwrap_or(0).unsigned_abs())
}

/// Refuses to add to what a learner stores once they store as much as they may. Changing or
/// deleting what they have is never refused here, and neither is studying.
pub(crate) async fn check_room(user_id: u64) -> laravel::Result<()> {
    let Some(most) = limits::of(user_id).await?.most_storage_bytes_per_learner else {
        return Ok(());
    };
    let now = laravel::now().timestamp();
    let measured = laravel::resolve::<Measured>().await?;

    if measured.had_room_lately(user_id, now) {
        return Ok(());
    }

    let used = used(user_id).await?;
    if used >= most.get() {
        return Err(over(Limit::Storage, full(used, most)));
    }
    measured.remember(user_id, now);

    Ok(())
}

impl Measured {
    fn had_room_lately(&self, user_id: u64, now: Timestamp) -> bool {
        let measured = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

        measured.get(&user_id).is_some_and(|at| trusted(*at, now))
    }

    fn remember(&self, user_id: u64, now: Timestamp) {
        let mut measured = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

        // Measurements too old to trust are dropped as new ones arrive, so the map stays as
        // small as the learners active in the last few minutes.
        measured.retain(|_, at| trusted(*at, now));
        measured.insert(user_id, now);
    }
}

fn trusted(at: Timestamp, now: Timestamp) -> bool {
    (0..TRUSTED_FOR).contains(&now.as_second().saturating_sub(at.as_second()))
}

fn full(used: u64, most: NonZeroU64) -> String {
    format!(
        "This account may store up to {} and stores {}, so nothing more can be added. Delete decks, cards or \
topics to make room.",
        megabytes(most.get()),
        megabytes(used)
    )
}

/// A size as people read it: `25 MB`, `1.5 MB`, `1 GB`, and `0.1 MB` for anything smaller.
pub fn megabytes(bytes: u64) -> String {
    const MB: u64 = 1_000_000;

    let (tenths, unit) = if bytes >= 1000 * MB {
        (bytes / (100 * MB), "GB")
    } else {
        ((bytes / (MB / 10)).max(u64::from(bytes > 0)), "MB")
    };

    if tenths.is_multiple_of(10) {
        format!("{} {unit}", tenths / 10)
    } else {
        format!("{}.{} {unit}", tenths / 10, tenths % 10)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn sizes_read_in_megabytes_and_gigabytes() {
        for (bytes, text) in [
            (0, "0 MB"),
            (1, "0.1 MB"),
            (99_999, "0.1 MB"),
            (1_500_000, "1.5 MB"),
            (25_000_000, "25 MB"),
            (25_090_000, "25 MB"),
            (999_999_999, "999.9 MB"),
            (1_000_000_000, "1 GB"),
            (1_250_000_000, "1.2 GB"),
            (20_000_000_000, "20 GB"),
        ] {
            assert_eq!(megabytes(bytes), text, "{bytes}");
        }
    }

    proptest! {
        /// The text never says more than is there, and is never more than a tenth of its unit under.
        #[test]
        fn a_size_is_rounded_down_by_less_than_a_tenth(bytes in 100_000u64..50_000_000_000) {
            let text = megabytes(bytes);
            let (number, unit) = text.split_once(' ').unwrap();
            let unit = if unit == "GB" { 1e9 } else { 1e6 };
            let said = number.parse::<f64>().unwrap() * unit;

            prop_assert!(said <= bytes as f64 + 1.0, "{text} for {bytes}");
            prop_assert!(bytes as f64 - said < unit / 10.0 + 1.0, "{text} for {bytes}");
        }
    }
}
