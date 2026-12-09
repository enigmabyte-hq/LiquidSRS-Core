use laravel::db::{self, Transaction};

/// The tutor's skill maps as rows: each subskill with its level and level history, concepts that
/// link subskills across topics, the areas a topic belongs to, and the subskill and level of each
/// card the tutor makes. The `skill_maps.subskills` list is still written, so the previous release
/// keeps working. Keys fold ASCII case only, as the tutor always has when matching names.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("skill_maps", |table| {
            table.jsonb("areas").default("[]");
        })
        .await?;

    tx.schema()
        .create("concepts", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.string("name");
            table.string("key");
            table.timestamps();

            table.unique(["user_id", "key"]);
        })
        .await?;

    tx.schema()
        .create("subskills", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.foreign_id("skill_map_id").constrained().cascade_on_delete();
            table.foreign_id("concept_id").nullable().references("concepts").null_on_delete();
            table.string("name");
            table.string("key");
            table.small_integer("level").default(0);
            table.small_integer("diagnosed_level").nullable();
            table.text("notes").nullable();
            table.timestamp("mastered_at").nullable();
            table.timestamps();

            table.unique(["skill_map_id", "key"]);
            table.index(["user_id", "concept_id"]);
        })
        .await?;

    tx.schema()
        .create("subskill_levels", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.foreign_id("subskill_id").constrained().cascade_on_delete();
            table.small_integer("level");
            table.string("source");
            table.timestamp("created_at").nullable();

            table.index(["subskill_id", "created_at"]);
        })
        .await?;

    tx.schema()
        .alter("cards", |table| {
            table.foreign_id("subskill_id").nullable().references("subskills").null_on_delete();
            table.small_integer("level").nullable();

            table.index(["subskill_id"]);
        })
        .await?;

    db::query!(
        r"
        GRANT SELECT, INSERT, UPDATE, DELETE ON concepts, subskills TO app_liquidsrs;
        GRANT SELECT, INSERT ON subskill_levels TO app_liquidsrs;
        GRANT USAGE, SELECT ON SEQUENCE concepts_id_seq, subskills_id_seq, subskill_levels_id_seq TO app_liquidsrs;

        ALTER TABLE concepts ENABLE ROW LEVEL SECURITY;
        ALTER TABLE subskills ENABLE ROW LEVEL SECURITY;
        ALTER TABLE subskill_levels ENABLE ROW LEVEL SECURITY;

        CREATE POLICY owner ON concepts TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (user_id = app_user_id());

        CREATE POLICY owner ON subskills TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (
                user_id = app_user_id()
                AND EXISTS (SELECT 1 FROM skill_maps WHERE skill_maps.id = skill_map_id)
                AND (concept_id IS NULL OR EXISTS (SELECT 1 FROM concepts WHERE concepts.id = concept_id))
            );

        CREATE POLICY owner ON subskill_levels TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (user_id = app_user_id() AND EXISTS (SELECT 1 FROM subskills WHERE subskills.id = subskill_id));

        DROP POLICY owner ON cards;
        CREATE POLICY owner ON cards TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (
                user_id = app_user_id()
                AND EXISTS (SELECT 1 FROM decks WHERE decks.id = deck_id)
                AND (subskill_id IS NULL OR EXISTS (SELECT 1 FROM subskills WHERE subskills.id = subskill_id))
            );

        INSERT INTO subskills (user_id, skill_map_id, name, key, level, notes, mastered_at, created_at, updated_at)
        SELECT DISTINCT ON (skill_maps.id, translate(btrim(subskill->>'name'), 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz'))
            skill_maps.user_id,
            skill_maps.id,
            left(btrim(subskill->>'name'), 255),
            left(translate(btrim(subskill->>'name'), 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz'), 255),
            LEAST(GREATEST(COALESCE((subskill->>'level')::smallint, 0), 0), 5),
            subskill->>'notes',
            CASE WHEN COALESCE((subskill->>'level')::smallint, 0) >= 4 THEN skill_maps.updated_at END,
            skill_maps.updated_at,
            skill_maps.updated_at
        FROM skill_maps, jsonb_array_elements(skill_maps.subskills) AS subskill
        WHERE btrim(COALESCE(subskill->>'name', '')) <> ''
        ORDER BY skill_maps.id, translate(btrim(subskill->>'name'), 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz');

        INSERT INTO subskill_levels (user_id, subskill_id, level, source, created_at)
        SELECT user_id, id, level, 'session', updated_at FROM subskills;
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
