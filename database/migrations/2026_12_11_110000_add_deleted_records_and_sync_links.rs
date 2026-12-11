use laravel::db::{self, Transaction};

/// What syncing two servers needs: the uids of decks and cards a learner deleted, so a delete
/// reaches the other server instead of the row coming back, and the server a learner syncs with.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("deleted_records", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.uuid("uid");
            table.timestamp("deleted_at");

            table.unique(["user_id", "uid"]);
        })
        .await?;

    tx.schema()
        .create("sync_links", |table| {
            table.id();
            table.foreign_id("user_id").unique().constrained().cascade_on_delete();
            table.text("url");
            table.text("token");
            table.timestamp("last_synced_at").nullable();
            table.timestamps();
        })
        .await?;

    db::query!(
        r"
        GRANT SELECT, INSERT, DELETE ON deleted_records TO app_liquidsrs;
        GRANT USAGE, SELECT ON SEQUENCE deleted_records_id_seq TO app_liquidsrs;
        ALTER TABLE deleted_records ENABLE ROW LEVEL SECURITY;
        CREATE POLICY owner ON deleted_records TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (user_id = app_user_id());

        GRANT SELECT, INSERT, UPDATE, DELETE ON sync_links TO app_liquidsrs;
        GRANT USAGE, SELECT ON SEQUENCE sync_links_id_seq TO app_liquidsrs;
        ALTER TABLE sync_links ENABLE ROW LEVEL SECURITY;
        CREATE POLICY owner ON sync_links TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (user_id = app_user_id());
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
