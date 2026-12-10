use laravel::db::{self, Transaction};

/// A subskill keeps its latest level changes, so the application may delete older ones.
pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!("GRANT DELETE ON subskill_levels TO app_liquidsrs")
        .unprepared()
        .await?;

    Ok(())
}
