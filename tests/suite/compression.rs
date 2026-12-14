//! Long values in a learner's rows are compressed with LZ4 where PostgreSQL has it.

use app::models::{Card, Deck, User};
use laravel::db;
use laravel::model::create;
use laravel::testing::prelude::*;

async fn has_lz4() -> bool {
    db::query!("SELECT 'lz4' = ANY (enumvals) FROM pg_settings WHERE name = 'default_toast_compression'")
        .scalar::<bool>()
        .await
        .unwrap()
        .unwrap_or(false)
}

/// A table added for learners later has to choose LZ4 for its long columns too.
#[laravel::test]
async fn every_long_column_of_a_learners_table_uses_lz4(_app: Application) {
    if !has_lz4().await {
        return;
    }

    let others = db::query!(
        r"
        SELECT coalesce(string_agg(c.relname || '.' || a.attname, ', ' ORDER BY c.relname, a.attname), '')
        FROM pg_class c
        JOIN pg_attribute a ON a.attrelid = c.oid
        WHERE c.relnamespace = current_schema()::regnamespace
            AND c.relkind = 'r'
            AND c.relrowsecurity
            AND a.attnum > 0
            AND NOT a.attisdropped
            AND a.attstorage IN ('x', 'm')
            AND a.attcompression <> 'l'
        "
    )
    .scalar::<String>()
    .await
    .unwrap();

    assert_eq!(
        others.unwrap_or_default(),
        "",
        "call use_lz4_for_long_values() in the migration that added these"
    );
}

#[laravel::test]
async fn a_long_card_is_stored_with_lz4_and_reads_back_the_same(_app: Application) {
    let user = User::factory().create().await.unwrap();
    let deck = create!(Deck {
        user: &user,
        name: "Biology"
    })
    .await
    .unwrap();
    let html = "<section class=\"cell\"><b>Mitochondria</b> make ATP.</section>".repeat(400);
    let card = create!(Card {
        deck_id: deck.id,
        user_id: user.id,
        front: "Q",
        back: "A",
        html: Some(html.clone())
    })
    .await
    .unwrap();

    assert_eq!(Card::find_or_fail(card.id).await.unwrap().html, Some(html));

    if has_lz4().await {
        let id = card.id;
        let method = db::query!("SELECT pg_column_compression(html) FROM cards WHERE id = {id}")
            .scalar::<String>()
            .await
            .unwrap();

        assert_eq!(method.as_deref(), Some("lz4"));
    }
}
