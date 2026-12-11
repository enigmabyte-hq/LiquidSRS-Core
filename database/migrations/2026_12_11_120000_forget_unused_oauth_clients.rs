use laravel::db::{self, Transaction};

/// Lets the application remove assistants that registered and were never approved. A database
/// function does it, because the application's role sees only one learner's tokens and codes.
pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!(
        r"
        CREATE FUNCTION forget_unused_oauth_clients(registered_before timestamptz, at timestamptz) RETURNS void
            LANGUAGE sql SECURITY DEFINER
            SET search_path = pg_catalog, public
            AS $$
                DELETE FROM public.oauth_clients client
                WHERE client.created_at < registered_before
                    AND NOT EXISTS (SELECT 1 FROM public.api_tokens WHERE oauth_client_id = client.id)
                    AND NOT EXISTS (SELECT 1 FROM public.oauth_refresh_tokens WHERE client_id = client.id)
                    AND NOT EXISTS (
                        SELECT 1 FROM public.oauth_codes WHERE client_id = client.id AND expires_at > at
                    )
            $$;
        REVOKE ALL ON FUNCTION forget_unused_oauth_clients(timestamptz, timestamptz) FROM PUBLIC;
        GRANT EXECUTE ON FUNCTION forget_unused_oauth_clients(timestamptz, timestamptz) TO app_liquidsrs;
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
