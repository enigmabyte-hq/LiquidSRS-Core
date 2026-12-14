use laravel::db::{self, Transaction};

/// Long values in a learner's rows, such as a card's HTML, are compressed with LZ4 from here on,
/// which costs less to write and read than PostgreSQL's own method. Rows already stored stay as
/// they are and stay readable. A PostgreSQL built without LZ4 keeps its own method.
///
/// A later migration that adds a learner's table or a long column calls
/// `use_lz4_for_long_values()` after it.
pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!(
        r"
        CREATE FUNCTION use_lz4_for_long_values() RETURNS void
        LANGUAGE plpgsql
        SET search_path FROM CURRENT
        AS $$
        DECLARE
            long_value record;
        BEGIN
            IF NOT EXISTS (
                SELECT FROM pg_settings
                WHERE name = 'default_toast_compression' AND 'lz4' = ANY (enumvals)
            ) THEN
                RETURN;
            END IF;

            FOR long_value IN
                SELECT c.oid::regclass AS learner_table, a.attname AS name
                FROM pg_class c
                JOIN pg_attribute a ON a.attrelid = c.oid
                WHERE c.relnamespace = current_schema()::regnamespace
                    AND c.relkind = 'r'
                    AND c.relrowsecurity
                    AND a.attnum > 0
                    AND NOT a.attisdropped
                    AND a.attstorage IN ('x', 'm')
            LOOP
                EXECUTE format(
                    'ALTER TABLE %s ALTER COLUMN %I SET COMPRESSION lz4',
                    long_value.learner_table,
                    long_value.name
                );
            END LOOP;
        END
        $$;

        SELECT use_lz4_for_long_values();
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
