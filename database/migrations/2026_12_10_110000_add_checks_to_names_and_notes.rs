use laravel::db::{self, Transaction};

/// The lengths and counts the application already keeps names, notes and request ids to, as
/// checks on new and changed rows. Rows already stored are left as they are. A deck the tutor
/// makes is named after its topic with "Tutor: " before it, so a deck's name may be 7 longer.
pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!(
        r"
        ALTER TABLE decks
            ADD CONSTRAINT decks_name_length CHECK (char_length(name) BETWEEN 1 AND 127) NOT VALID,
            ADD CONSTRAINT decks_description_length
                CHECK (description IS NULL OR char_length(description) <= 1000) NOT VALID;

        ALTER TABLE api_tokens
            ADD CONSTRAINT api_tokens_name_length CHECK (char_length(name) BETWEEN 1 AND 120) NOT VALID;

        ALTER TABLE card_history
            ADD CONSTRAINT card_history_request_id_length
                CHECK (request_id IS NULL OR char_length(request_id) BETWEEN 1 AND 100) NOT VALID;

        ALTER TABLE skill_maps
            ADD CONSTRAINT skill_maps_topic_length CHECK (char_length(topic) BETWEEN 1 AND 120) NOT VALID,
            ADD CONSTRAINT skill_maps_notes_length CHECK (notes IS NULL OR char_length(notes) <= 10000) NOT VALID,
            ADD CONSTRAINT skill_maps_areas_count CHECK (jsonb_array_length(areas) <= 10) NOT VALID,
            ADD CONSTRAINT skill_maps_subskills_count CHECK (jsonb_array_length(subskills) <= 200) NOT VALID;

        ALTER TABLE subskills
            ADD CONSTRAINT subskills_name_length CHECK (char_length(name) BETWEEN 1 AND 120) NOT VALID,
            ADD CONSTRAINT subskills_notes_length CHECK (notes IS NULL OR char_length(notes) <= 10000) NOT VALID,
            ADD CONSTRAINT subskills_level CHECK (level BETWEEN 0 AND 5) NOT VALID;

        ALTER TABLE concepts
            ADD CONSTRAINT concepts_name_length CHECK (char_length(name) BETWEEN 1 AND 120) NOT VALID;
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
