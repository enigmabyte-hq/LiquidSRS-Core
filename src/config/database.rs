use laravel::config::database::{ConnectionConfig, Database};
use laravel::config::{self, Env};

/// The connection for accounts, sessions, the cache and the queue.
pub const ACCOUNTS: &str = "accounts";

#[config::section]
fn database(env: &Env) -> Database {
    let mut database = Database::from_env(env);
    let local = "postgres://postgres@127.0.0.1/liquidsrs";

    database
        .add_connection("postgres", ConnectionConfig::new(local))
        .apply_env(env);

    // Without a URL of its own, the connection logs in as the default one does and changes role,
    // which a login that isn't allowed to become the accounts role fails at.
    let accounts = env
        .get::<String>("ACCOUNTS_DATABASE_URL")
        .or_else(|| env.get("DATABASE_URL"))
        .unwrap_or_else(|| local.to_owned());

    database.add_connection(
        ACCOUNTS,
        ConnectionConfig::new(accounts).initialize("SET ROLE app_liquidsrs_accounts"),
    );

    database
}
