use laravel::db::{self, Transaction};

/// A card's level within its subskill, the size of a feedback note's context and the length of
/// the keys names are matched by, as checks on new and changed rows. Rows already stored are left
/// as they are. The database measures a context as it prints it, with spaces the application's
/// count leaves out, so it takes up to twice the 2,000 bytes the application does.
pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!(
        r"
        ALTER TABLE cards
            ADD CONSTRAINT cards_level CHECK (level IS NULL OR level BETWEEN 1 AND 5) NOT VALID;

        ALTER TABLE feedback
            ADD CONSTRAINT feedback_context_size
                CHECK (context IS NULL OR octet_length(context::text) <= 4000) NOT VALID;

        ALTER TABLE subskills
            ADD CONSTRAINT subskills_key_length CHECK (char_length(key) BETWEEN 1 AND 120) NOT VALID;

        ALTER TABLE concepts
            ADD CONSTRAINT concepts_key_length CHECK (char_length(key) BETWEEN 1 AND 120) NOT VALID;
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
