use laravel::db::{self, Transaction};

/// A subskill's prerequisites and kept answers follow it when it moves to another topic.
pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!(
        r"
        ALTER TABLE subskill_prerequisites
            DROP CONSTRAINT subskill_prerequisites_subskill,
            DROP CONSTRAINT subskill_prerequisites_required,
            ADD CONSTRAINT subskill_prerequisites_subskill FOREIGN KEY (subskill_id, skill_map_id)
                REFERENCES subskills (id, skill_map_id) ON DELETE CASCADE ON UPDATE CASCADE,
            ADD CONSTRAINT subskill_prerequisites_required FOREIGN KEY (required_id, skill_map_id)
                REFERENCES subskills (id, skill_map_id) ON DELETE CASCADE ON UPDATE CASCADE;

        ALTER TABLE subskill_answers
            DROP CONSTRAINT subskill_answers_subskill,
            ADD CONSTRAINT subskill_answers_subskill FOREIGN KEY (subskill_id, skill_map_id)
                REFERENCES subskills (id, skill_map_id) ON DELETE CASCADE ON UPDATE CASCADE;
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
