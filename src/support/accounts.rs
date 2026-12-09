//! Accounts, sessions, the cache and the queue live behind their own database role,
//! `app_liquidsrs_accounts`, on their own connection. The connection that reads and writes
//! learners' decks and cards can't touch them, and this one can't touch decks and cards.

use laravel::auth::UserProvider;
use laravel::config::app::Environment;
use laravel::db;
use laravel::hash::PasswordHash;

use crate::config::database::ACCOUNTS;
use crate::models::User;

/// Runs `work` where the `users` table can be reached. A query picks its connection when it is
/// built, so `work` builds its queries itself.
///
/// A test runs in one transaction that never commits, and a second connection couldn't see the
/// rows in it. So tests stay on the one connection and change role for as long as `work` runs,
/// which checks the same grants.
pub async fn within<T>(work: impl AsyncFnOnce() -> T) -> laravel::Result<T> {
    if !matches!(laravel::config().app.env, Environment::Testing) {
        return Ok(db::using_connection(ACCOUNTS, async { work().await }).await);
    }

    let role = db::query!("SELECT current_setting('role')")
        .scalar::<String>()
        .await?
        .unwrap_or_else(|| "none".to_owned());

    db::query!("SET LOCAL ROLE app_liquidsrs_accounts").statement().await?;

    let outcome = work().await;

    db::query!("SELECT set_config('role', {role}, true)")
        .statement()
        .await?;

    Ok(outcome)
}

/// A model remembers the connection it was read from and sends its relationships' queries there.
/// A learner's decks and cards aren't reachable from the accounts connection, so a user leaves
/// it as if read from the default one.
pub async fn find(id: u64) -> laravel::Result<Option<User>> {
    Ok(within(async || User::find(id).await).await??.map(detached))
}

fn detached(mut user: User) -> User {
    user.__connection = Default::default();

    user
}

/// Finds and updates users for the session guard on the accounts connection.
pub struct Users;

impl UserProvider for Users {
    type User = User;

    async fn find(&self, id: &u64) -> laravel::Result<Option<User>> {
        find(*id).await
    }

    async fn find_for_login(&self, email: &str) -> laravel::Result<Option<User>> {
        Ok(within(async || User::first_where(User::email.eq(email)).await)
            .await??
            .map(detached))
    }

    /// Users have no password, so nothing can set one.
    async fn update_password(&self, _: &User, _: &PasswordHash) -> laravel::Result<()> {
        Err(laravel::Error::msg("LiquidSRS users have no password"))
    }

    async fn update_remember_token(&self, user: &User, token: &str) -> laravel::Result<()> {
        let id = user.id;

        within(async || {
            db::query!("UPDATE users SET remember_token = {token} WHERE id = {id}")
                .update()
                .await?;

            Ok(())
        })
        .await?
    }
}
