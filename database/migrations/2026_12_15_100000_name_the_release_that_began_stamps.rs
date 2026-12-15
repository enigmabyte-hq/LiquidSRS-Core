use laravel::db::{self, Transaction};

/// Stamps began during the work on 0.3.0, while builds still called themselves 0.2.0. Every stamp
/// that says 0.2.0 was written by such a build, so it is named for the release it belongs to.
pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!(
        r"
        UPDATE origins SET core_version = '0.3.0'
        WHERE core_version = '0.2.0'
          AND NOT EXISTS (
              SELECT 1 FROM origins AS named
              WHERE named.user_id = origins.user_id AND named.core_version = '0.3.0'
                AND named.core_commit = origins.core_commit AND named.model = origins.model
                AND named.client = origins.client
          )
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
