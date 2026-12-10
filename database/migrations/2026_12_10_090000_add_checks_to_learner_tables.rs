use laravel::db::{self, Transaction};

/// The lengths, grades and counts the application already keeps to, as checks on new and changed
/// rows. Rows already stored are left as they are.
pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!(
        r"
        ALTER TABLE cards
            ADD CONSTRAINT cards_front_length CHECK (char_length(front) <= 10000) NOT VALID,
            ADD CONSTRAINT cards_back_length CHECK (char_length(back) <= 10000) NOT VALID,
            ADD CONSTRAINT cards_html_length CHECK (html IS NULL OR octet_length(html) <= 100000) NOT VALID;

        ALTER TABLE card_state
            ADD CONSTRAINT card_state_counts CHECK (reps >= 0 AND lapses >= 0) NOT VALID;

        ALTER TABLE card_history
            ADD CONSTRAINT card_history_grade CHECK (grade BETWEEN 1 AND 4) NOT VALID;

        ALTER TABLE skill_maps
            ADD CONSTRAINT skill_maps_target_level CHECK (target_level BETWEEN 0 AND 5) NOT VALID;

        ALTER TABLE feedback
            ADD CONSTRAINT feedback_message_length CHECK (char_length(message) <= 4000) NOT VALID;
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
