use laravel::db::{self, Transaction};

/// The application reads and writes as `app_liquidsrs`, a role that owns no table and can't bypass row-level
/// security. Each learner's rows are visible only while `app.user_id` names that learner, so a
/// query that forgets its ownership check returns nothing instead of someone else's data.
pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!(
        r"
        DO $$
        BEGIN
            IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'app_liquidsrs') THEN
                CREATE ROLE app_liquidsrs NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS;
            END IF;
        EXCEPTION WHEN duplicate_object OR unique_violation THEN
            NULL;
        END
        $$;

        CREATE FUNCTION app_user_id() RETURNS bigint
            LANGUAGE sql STABLE
            SET search_path = pg_catalog
            AS $$ SELECT NULLIF(current_setting('app.user_id', true), '')::bigint $$;

        REVOKE ALL ON ALL TABLES IN SCHEMA public FROM app_liquidsrs;
        GRANT USAGE ON SCHEMA public TO app_liquidsrs;
        GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO app_liquidsrs;

        GRANT SELECT, INSERT, UPDATE, DELETE ON
            users, sessions, cache, cache_locks, jobs, job_batches, job_batch_jobs, failed_jobs,
            decks, cards, card_state, card_history, skill_maps
            TO app_liquidsrs;
        GRANT SELECT ON public_decks, public_deck_cards, migrations TO app_liquidsrs;
        GRANT SELECT, INSERT, DELETE ON api_tokens TO app_liquidsrs;

        ALTER TABLE decks ENABLE ROW LEVEL SECURITY;
        ALTER TABLE cards ENABLE ROW LEVEL SECURITY;
        ALTER TABLE card_state ENABLE ROW LEVEL SECURITY;
        ALTER TABLE card_history ENABLE ROW LEVEL SECURITY;
        ALTER TABLE skill_maps ENABLE ROW LEVEL SECURITY;
        ALTER TABLE api_tokens ENABLE ROW LEVEL SECURITY;

        CREATE POLICY owner ON decks TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (user_id = app_user_id());

        CREATE POLICY owner ON cards TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (user_id = app_user_id() AND EXISTS (SELECT 1 FROM decks WHERE decks.id = deck_id));

        CREATE POLICY owner ON card_state TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (user_id = app_user_id() AND EXISTS (SELECT 1 FROM cards WHERE cards.id = card_id));

        CREATE POLICY owner ON card_history TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (user_id = app_user_id() AND EXISTS (SELECT 1 FROM cards WHERE cards.id = card_id));

        CREATE POLICY owner ON skill_maps TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (
                user_id = app_user_id()
                AND (deck_id IS NULL OR EXISTS (SELECT 1 FROM decks WHERE decks.id = deck_id))
            );

        CREATE POLICY owner ON api_tokens TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (user_id = app_user_id());

        CREATE FUNCTION authenticate_api_token(hash text) RETURNS bigint
            LANGUAGE sql SECURITY DEFINER
            SET search_path = pg_catalog, public
            AS $$
                UPDATE public.api_tokens SET last_used_at = now() AT TIME ZONE 'UTC'
                WHERE token_hash = hash
                RETURNING user_id
            $$;

        REVOKE ALL ON FUNCTION authenticate_api_token(text) FROM PUBLIC;
        GRANT EXECUTE ON FUNCTION authenticate_api_token(text) TO app_liquidsrs;
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
