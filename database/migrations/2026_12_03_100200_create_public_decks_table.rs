use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("public_decks", |table| {
            table.id();
            table.string("slug").unique();
            table.string("title");
            table.text("description");
            table.string("language").nullable();
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("public_deck_cards", |table| {
            table.id();
            table.foreign_id("public_deck_id").constrained().cascade_on_delete();
            table.integer("position").default(0);
            table.string("kind").default("basic");
            table.text("front");
            table.text("back");
            table.text("html").nullable();
            table.timestamps();

            table.index(["public_deck_id", "position"]);
        })
        .await
}
