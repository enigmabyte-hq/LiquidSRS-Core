use laravel::db::{self, Transaction};

/// Accounts, sessions, the cache and the queue move behind a second role, `app_liquidsrs_accounts`,
/// which the application uses on a connection of its own. `app_liquidsrs`, which serves learners'
/// decks and cards, loses those tables, so nothing that goes wrong in a query over learners' data
/// can read a password hash or a session. The accounts role can't read decks or cards either.
pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!(
        r"
        DO $$
        BEGIN
            IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'app_liquidsrs_accounts') THEN
                CREATE ROLE app_liquidsrs_accounts NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS;
            END IF;
        EXCEPTION WHEN duplicate_object OR unique_violation THEN
            NULL;
        END
        $$;

        REVOKE ALL ON ALL TABLES IN SCHEMA public FROM app_liquidsrs_accounts;
        REVOKE ALL ON ALL SEQUENCES IN SCHEMA public FROM app_liquidsrs_accounts;
        GRANT USAGE ON SCHEMA public TO app_liquidsrs_accounts;

        GRANT SELECT, INSERT, UPDATE, DELETE ON
            users, sessions, cache, cache_locks, jobs, job_batches, job_batch_jobs, failed_jobs
            TO app_liquidsrs_accounts;
        GRANT USAGE, SELECT ON SEQUENCE users_id_seq, jobs_id_seq, failed_jobs_id_seq TO app_liquidsrs_accounts;

        REVOKE ALL ON
            users, sessions, cache, cache_locks, jobs, job_batches, job_batch_jobs, failed_jobs
            FROM app_liquidsrs;
        REVOKE ALL ON SEQUENCE users_id_seq, jobs_id_seq, failed_jobs_id_seq FROM app_liquidsrs;
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
