use laravel::db::{self, Transaction};

/// Assistants that sign in with OAuth, and the codes a learner signs in with to approve one: the clients they register, the one-time codes a learner's
/// approval gives them, and the refresh tokens that go with each access token. Codes and refresh
/// tokens are redeemed by database functions, because a client presents them before the request
/// knows its learner.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("oauth_clients", |table| {
            table.uuid("id").primary();
            table.string("name");
            table.jsonb("redirect_uris");
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("oauth_codes", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.foreign_uuid("client_id").references("oauth_clients").cascade_on_delete();
            table.string("code_hash").unique();
            table.text("redirect_uri");
            table.string("code_challenge");
            table.text("resource");
            table.timestamp("expires_at");
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("oauth_refresh_tokens", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.foreign_uuid("client_id").references("oauth_clients").cascade_on_delete();
            table.foreign_id("api_token_id").nullable().constrained().null_on_delete();
            table.string("token_hash").unique();
            table.text("resource");
            table.timestamp("used_at").nullable();
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("login_codes", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.string("code_hash");
            table.small_integer("attempts").default(0);
            table.timestamp("expires_at");
            table.timestamps();

            table.index(["user_id"]);
        })
        .await?;

    db::query!(
        r"
        GRANT SELECT, INSERT, UPDATE, DELETE ON login_codes TO app_liquidsrs;
        GRANT USAGE, SELECT ON SEQUENCE login_codes_id_seq TO app_liquidsrs;
        ALTER TABLE login_codes ENABLE ROW LEVEL SECURITY;
        CREATE POLICY owner ON login_codes TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (user_id = app_user_id());

        ALTER TABLE api_tokens ADD COLUMN oauth_client_id uuid REFERENCES oauth_clients (id) ON DELETE CASCADE;

        GRANT SELECT, INSERT ON oauth_clients TO app_liquidsrs;

        GRANT SELECT, INSERT, DELETE ON oauth_codes TO app_liquidsrs;
        GRANT USAGE, SELECT ON SEQUENCE oauth_codes_id_seq TO app_liquidsrs;
        ALTER TABLE oauth_codes ENABLE ROW LEVEL SECURITY;
        CREATE POLICY owner ON oauth_codes TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (user_id = app_user_id());

        GRANT SELECT, INSERT, UPDATE, DELETE ON oauth_refresh_tokens TO app_liquidsrs;
        GRANT USAGE, SELECT ON SEQUENCE oauth_refresh_tokens_id_seq TO app_liquidsrs;
        ALTER TABLE oauth_refresh_tokens ENABLE ROW LEVEL SECURITY;
        CREATE POLICY owner ON oauth_refresh_tokens TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (user_id = app_user_id());

        CREATE FUNCTION take_oauth_code(hash text) RETURNS SETOF oauth_codes
            LANGUAGE sql SECURITY DEFINER
            SET search_path = pg_catalog, public
            AS $$
                DELETE FROM public.oauth_codes WHERE code_hash = hash RETURNING *
            $$;
        REVOKE ALL ON FUNCTION take_oauth_code(text) FROM PUBLIC;
        GRANT EXECUTE ON FUNCTION take_oauth_code(text) TO app_liquidsrs;

        CREATE FUNCTION oauth_refresh_token_owner(hash text) RETURNS bigint
            LANGUAGE sql SECURITY DEFINER STABLE
            SET search_path = pg_catalog, public
            AS $$
                SELECT user_id FROM public.oauth_refresh_tokens WHERE token_hash = hash
            $$;
        REVOKE ALL ON FUNCTION oauth_refresh_token_owner(text) FROM PUBLIC;
        GRANT EXECUTE ON FUNCTION oauth_refresh_token_owner(text) TO app_liquidsrs;
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
