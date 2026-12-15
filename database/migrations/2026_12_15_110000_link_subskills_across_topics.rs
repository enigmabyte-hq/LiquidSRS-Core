use laravel::db::{self, Transaction};

/// A subskill can teach several concepts, and can need subskills of other topics first.
/// `subskills.concept_id` stays as the first concept, which is what the previous release reads
/// and writes. A prerequisite still carries the topic of the subskill that needs it, and the
/// subskill it needs may now be in any of the learner's topics.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("subskill_concepts", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.foreign_id("subskill_id").constrained().cascade_on_delete();
            table.foreign_id("concept_id").constrained().cascade_on_delete();
            table.timestamp("created_at").nullable();

            table.unique(["subskill_id", "concept_id"]);
            table.index(["concept_id"]);
        })
        .await?;

    db::query!(
        r"
        INSERT INTO subskill_concepts (user_id, subskill_id, concept_id, created_at)
        SELECT user_id, id, concept_id, now() FROM subskills WHERE concept_id IS NOT NULL;

        GRANT SELECT, INSERT, DELETE ON subskill_concepts TO app_liquidsrs;
        GRANT USAGE, SELECT ON SEQUENCE subskill_concepts_id_seq TO app_liquidsrs;

        ALTER TABLE subskill_concepts ENABLE ROW LEVEL SECURITY;

        CREATE POLICY owner ON subskill_concepts TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (
                user_id = app_user_id()
                AND EXISTS (SELECT 1 FROM subskills WHERE subskills.id = subskill_id)
                AND EXISTS (SELECT 1 FROM concepts WHERE concepts.id = concept_id)
            );

        SELECT use_lz4_for_long_values();

        ALTER TABLE subskill_prerequisites
            DROP CONSTRAINT subskill_prerequisites_required,
            ADD CONSTRAINT subskill_prerequisites_required FOREIGN KEY (required_id)
                REFERENCES subskills (id) ON DELETE CASCADE;

        DROP POLICY owner ON subskill_prerequisites;

        CREATE POLICY owner ON subskill_prerequisites TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (
                user_id = app_user_id()
                AND EXISTS (SELECT 1 FROM skill_maps WHERE skill_maps.id = skill_map_id)
                AND EXISTS (SELECT 1 FROM subskills WHERE subskills.id = required_id)
            );
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
