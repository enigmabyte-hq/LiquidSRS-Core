use laravel::db::{self, Transaction};

/// A deck, card or review keeps its uid wherever the learner's archive is imported, so importing
/// the same archive twice adds nothing the second time.
pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!(
        "ALTER TABLE decks ADD COLUMN uid uuid NOT NULL DEFAULT gen_random_uuid();
         ALTER TABLE cards ADD COLUMN uid uuid NOT NULL DEFAULT gen_random_uuid();
         ALTER TABLE card_history ADD COLUMN uid uuid NOT NULL DEFAULT gen_random_uuid();
         CREATE UNIQUE INDEX decks_user_id_uid_unique ON decks (user_id, uid);
         CREATE UNIQUE INDEX cards_user_id_uid_unique ON cards (user_id, uid);
         CREATE UNIQUE INDEX card_history_user_id_uid_unique ON card_history (user_id, uid)"
    )
    .unprepared()
    .await?;

    Ok(())
}
