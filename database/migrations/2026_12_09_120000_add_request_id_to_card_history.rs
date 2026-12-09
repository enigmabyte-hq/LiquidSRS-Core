use laravel::db::{self, Transaction};

/// A client that retries a review sends the same request id, and the review is recorded once.
pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!(
        "ALTER TABLE card_history ADD COLUMN request_id text;
         CREATE UNIQUE INDEX card_history_user_id_request_id_unique ON card_history (user_id, request_id)"
    )
    .unprepared()
    .await?;

    Ok(())
}
