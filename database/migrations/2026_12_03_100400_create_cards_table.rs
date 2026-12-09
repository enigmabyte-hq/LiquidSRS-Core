use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("cards", |table| {
            table.id();
            table.foreign_id("deck_id").constrained().cascade_on_delete();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.string("kind").default("basic");
            table.text("front");
            table.text("back");
            table.text("html").nullable();
            table.integer("cloze_index").nullable();
            table.string("source").default("web");
            table.timestamps();

            table.index(["user_id", "deck_id"]);
        })
        .await?;

    tx.schema()
        .create("card_state", |table| {
            table.id();
            table.foreign_id("card_id").unique().constrained().cascade_on_delete();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.timestamp("due_at");
            table.double("stability").nullable();
            table.double("difficulty").nullable();
            table.double("stability_fast").nullable();
            table.integer("reps").default(0);
            table.integer("lapses").default(0);
            table.timestamp("last_reviewed_at").nullable();
            table.timestamps();

            table.index(["user_id", "due_at"]);
        })
        .await?;

    tx.schema()
        .create("card_history", |table| {
            table.id();
            table.foreign_id("card_id").constrained().cascade_on_delete();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.small_integer("grade");
            table.string("source").default("web");
            table.timestamp("reviewed_at");
            table.double("elapsed_days");
            table.double("scheduled_days");
            table.double("stability");
            table.double("difficulty");
            table.double("retrievability").nullable();

            table.index(["user_id", "reviewed_at"]);
            table.index(["card_id", "reviewed_at"]);
        })
        .await
}
