use laravel::db::{self, Transaction};

/// `learner_storage_bytes(id)` adds up the size of every row a learner owns: each row of each
/// table that has row-level security and a `user_id`. A table an application adds with both is
/// counted without a change here.
pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!(
        r"
        CREATE FUNCTION learner_storage_bytes(learner bigint) RETURNS bigint
        LANGUAGE plpgsql STABLE AS $$
        DECLARE
            owned regclass;
            held bigint;
            total bigint := 0;
        BEGIN
            FOR owned IN
                SELECT tables.oid::regclass
                FROM pg_class tables
                JOIN pg_attribute columns ON columns.attrelid = tables.oid
                WHERE tables.relkind = 'r'
                    AND tables.relrowsecurity
                    AND tables.relnamespace = current_schema()::regnamespace
                    AND columns.attname = 'user_id'
                    AND NOT columns.attisdropped
            LOOP
                EXECUTE format('SELECT COALESCE(SUM(pg_column_size(owned.*)), 0) FROM %s owned WHERE user_id = $1', owned)
                    INTO held USING learner;
                total := total + held;
            END LOOP;

            RETURN total;
        END
        $$;
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
