use laravel::db::{self, Transaction};

/// Notes a learner sends about LiquidSRS itself. `shared` records whether they agreed to pass a
/// note on to the LiquidSRS team, and is empty when they weren't asked.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("feedback", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.text("message");
            table.jsonb("context").nullable();
            table.boolean("shared").nullable();
            table.timestamps();

            table.index(["user_id", "created_at"]);
        })
        .await?;

    db::query!(
        r"
        GRANT SELECT, INSERT ON feedback TO app_liquidsrs;
        GRANT USAGE, SELECT ON SEQUENCE feedback_id_seq TO app_liquidsrs;
        ALTER TABLE feedback ENABLE ROW LEVEL SECURITY;
        CREATE POLICY owner ON feedback TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (user_id = app_user_id());
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
