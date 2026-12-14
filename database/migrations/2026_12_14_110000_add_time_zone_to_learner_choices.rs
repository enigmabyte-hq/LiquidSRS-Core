use laravel::db::{self, Transaction};

/// The time zone a learner's study days are counted in, by its IANA name. Empty means UTC.
pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!(
        r"
        ALTER TABLE learner_choices
            ADD COLUMN time_zone varchar(64),
            ADD CONSTRAINT learner_choices_time_zone_length
                CHECK (time_zone IS NULL OR char_length(time_zone) BETWEEN 1 AND 64);
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
