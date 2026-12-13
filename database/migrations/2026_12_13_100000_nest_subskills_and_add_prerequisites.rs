use laravel::db::{self, Transaction};

/// Subskills can have parts, and can need other subskills of the same topic first. Every
/// existing subskill stays at the top of its topic, which is what the previous release shows.
/// Both links carry the topic in their foreign keys, so they stay within one topic.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("subskills", |table| {
            table.foreign_id("parent_id").nullable();

            table.index(["parent_id"]);
        })
        .await?;

    tx.schema()
        .create("subskill_prerequisites", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.foreign_id("skill_map_id").constrained().cascade_on_delete();
            table.foreign_id("subskill_id");
            table.foreign_id("required_id");
            table.timestamp("created_at").nullable();

            table.unique(["subskill_id", "required_id"]);
            table.index(["required_id"]);
        })
        .await?;

    db::query!(
        r"
        ALTER TABLE subskills
            ADD CONSTRAINT subskills_id_skill_map_id UNIQUE (id, skill_map_id),
            ADD CONSTRAINT subskills_parent FOREIGN KEY (parent_id, skill_map_id)
                REFERENCES subskills (id, skill_map_id) ON DELETE CASCADE,
            ADD CONSTRAINT subskills_parent_not_self CHECK (parent_id IS NULL OR parent_id <> id);

        ALTER TABLE subskill_prerequisites
            ADD CONSTRAINT subskill_prerequisites_subskill FOREIGN KEY (subskill_id, skill_map_id)
                REFERENCES subskills (id, skill_map_id) ON DELETE CASCADE,
            ADD CONSTRAINT subskill_prerequisites_required FOREIGN KEY (required_id, skill_map_id)
                REFERENCES subskills (id, skill_map_id) ON DELETE CASCADE,
            ADD CONSTRAINT subskill_prerequisites_not_self CHECK (subskill_id <> required_id);

        GRANT SELECT, INSERT, DELETE ON subskill_prerequisites TO app_liquidsrs;
        GRANT USAGE, SELECT ON SEQUENCE subskill_prerequisites_id_seq TO app_liquidsrs;

        ALTER TABLE subskill_prerequisites ENABLE ROW LEVEL SECURITY;

        CREATE POLICY owner ON subskill_prerequisites TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (
                user_id = app_user_id()
                AND EXISTS (SELECT 1 FROM skill_maps WHERE skill_maps.id = skill_map_id)
            );
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
