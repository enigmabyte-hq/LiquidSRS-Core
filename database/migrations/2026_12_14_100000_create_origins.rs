use laravel::db::{self, Transaction};

/// What made a card or subskill: the Core version and commit that saved it, and the model and
/// client the assistant reported. A learner has one row per distinct stamp, so items keep a small
/// key instead of repeating the names. Empty text means unknown. `reviewed_origin_id` is the
/// latest stamp that looked an item over, whether or not it changed it.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("origins", |table| {
            table.increments("id");
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.string("core_version");
            table.string("core_commit").default("");
            table.string("model").default("");
            table.string("client").default("");
            table.timestamp("created_at").nullable();

            table.unique(["user_id", "core_version", "core_commit", "model", "client"]);
        })
        .await?;

    db::query!(
        r"
        ALTER TABLE origins
            ADD CONSTRAINT origins_id_user_id UNIQUE (id, user_id),
            ADD CONSTRAINT origins_core_version_length CHECK (char_length(core_version) BETWEEN 1 AND 50),
            ADD CONSTRAINT origins_core_commit_length CHECK (char_length(core_commit) <= 40),
            ADD CONSTRAINT origins_model_length CHECK (char_length(model) <= 100),
            ADD CONSTRAINT origins_client_length CHECK (char_length(client) <= 120);

        ALTER TABLE cards
            ADD COLUMN origin_id integer,
            ADD COLUMN reviewed_origin_id integer,
            ADD COLUMN reviewed_at timestamp(0) without time zone,
            ADD CONSTRAINT cards_origin FOREIGN KEY (origin_id, user_id) REFERENCES origins (id, user_id),
            ADD CONSTRAINT cards_reviewed_origin FOREIGN KEY (reviewed_origin_id, user_id) REFERENCES origins (id, user_id);

        ALTER TABLE subskills
            ADD COLUMN origin_id integer,
            ADD COLUMN reviewed_origin_id integer,
            ADD COLUMN reviewed_at timestamp(0) without time zone,
            ADD CONSTRAINT subskills_origin FOREIGN KEY (origin_id, user_id) REFERENCES origins (id, user_id),
            ADD CONSTRAINT subskills_reviewed_origin FOREIGN KEY (reviewed_origin_id, user_id) REFERENCES origins (id, user_id);

        CREATE INDEX cards_origin_id ON cards (origin_id);
        CREATE INDEX subskills_origin_id ON subskills (origin_id);

        GRANT SELECT, INSERT ON origins TO app_liquidsrs;
        GRANT USAGE, SELECT ON SEQUENCE origins_id_seq TO app_liquidsrs;

        ALTER TABLE origins ENABLE ROW LEVEL SECURITY;

        CREATE POLICY owner ON origins TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (user_id = app_user_id());
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
