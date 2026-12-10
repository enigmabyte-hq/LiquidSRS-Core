//! Limits on how much one learner keeps are checked by counting, then writing.

use laravel::db;

/// Makes requests that add to one learner's decks, cards or topics take turns until the
/// transaction ends, so two at once can't both count before either writes.
pub async fn hold(user_id: u64) -> laravel::Result<()> {
    let learner = i64::try_from(user_id).map_err(|_| laravel::Error::msg("the learner's id is out of range"))?;

    db::query!("SELECT pg_advisory_xact_lock({learner})")
        .statement()
        .await?;

    Ok(())
}
