use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("skill_maps", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.foreign_id("deck_id").nullable().constrained().null_on_delete();
            table.string("topic");
            table.small_integer("target_level").default(4);
            table.jsonb("subskills").default("[]");
            table.text("notes").nullable();
            table.timestamps();

            table.unique(["user_id", "topic"]);
        })
        .await
}
