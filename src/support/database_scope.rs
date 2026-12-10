//! Row-level security in PostgreSQL decides which rows a request may touch. Every request runs in
//! one transaction as the restricted `app_liquidsrs` role, whatever role the connection logged in
//! with, and sees a learner's rows only once it acts as that learner.

use std::sync::atomic::{AtomicBool, Ordering};

use laravel::db;

use crate::config::limits::Limits;
use crate::models::User;

/// What a request made, and whether what it wrote is kept.
pub enum Outcome<T> {
    Keep(T),
    Discard(T),
}

/// Runs `work` in one transaction as the restricted role, seeing `user`'s rows when one is given.
/// What `work` wrote is kept when it succeeds and rolled back when it fails.
pub async fn within<T>(user: Option<&User>, work: impl AsyncFnOnce() -> laravel::Result<T>) -> laravel::Result<T> {
    let mut failure = None;

    let made = deciding(user, async || match work().await {
        Ok(made) => Ok(Outcome::Keep(Some(made))),
        Err(error) => {
            failure = Some(error);

            Ok(Outcome::Discard(None))
        }
    })
    .await?;

    match (made, failure) {
        (Some(made), _) => Ok(made),
        (None, Some(error)) => Err(error),
        (None, None) => Err(laravel::Error::msg("the request made nothing")),
    }
}

/// Like [`within`], but `work` says whether what it wrote is kept, so a request can answer with a
/// refusal and leave nothing behind.
pub async fn deciding<T>(
    user: Option<&User>,
    work: impl AsyncFnOnce() -> laravel::Result<Outcome<T>>,
) -> laravel::Result<T> {
    let mut transaction = db::begin().await?;

    let outcome = transaction
        .scope(async |_| {
            let before = enter().await?;

            let outcome = match user {
                Some(user) => match act_as(user).await {
                    Ok(()) => work().await,
                    Err(error) => Err(error),
                },
                None => work().await,
            };

            // After a failed query the transaction takes no more statements, and rolling it back
            // undoes the scope's settings anyway, so the work's own error is the one returned.
            match (leave(&before).await, outcome) {
                (Err(error), Ok(_)) => Err(error),
                (_, outcome) => outcome,
            }
        })
        .await;

    match outcome {
        Ok(Outcome::Keep(made)) => {
            transaction.commit().await?;

            Ok(made)
        }
        Ok(Outcome::Discard(made)) => {
            transaction.rollback().await?;

            Ok(made)
        }
        Err(error) => {
            transaction.rollback().await?;

            Err(error)
        }
    }
}

static LOGIN_CHECKED: AtomicBool = AtomicBool::new(false);

/// Whether the role the connection logged in with could read every learner's rows outside a
/// scope: a superuser, a role that bypasses row-level security, or the owner of the tables.
pub async fn login_sees_every_row() -> laravel::Result<bool> {
    let unrestricted = db::query!(
        "SELECT rolsuper OR rolbypassrls OR EXISTS (
             SELECT 1 FROM pg_tables
             WHERE schemaname = 'public' AND tablename = 'decks' AND tableowner = session_user
         )
         FROM pg_roles WHERE rolname = session_user"
    )
    .scalar::<bool>()
    .await?;

    Ok(unrestricted.unwrap_or(false))
}

/// Logs once per process, in production, when the server's login could read every learner's
/// rows. Commands and migrations log in as the owner on purpose, so only the server asks.
pub async fn report_login_once() {
    if !laravel::config().app.env.is_production() || LOGIN_CHECKED.swap(true, Ordering::Relaxed) {
        return;
    }

    match login_sees_every_row().await {
        Ok(true) => tracing::warn!(
            "the server logs in to PostgreSQL as a role that can read every learner's rows; \
             set DATABASE_URL to log in as app_liquidsrs"
        ),
        Ok(false) => {}
        Err(error) => tracing::warn!(error = ?error, "the server's database login could not be checked"),
    }
}

fn longest_query() -> Option<String> {
    laravel::config()
        .section::<Limits>()
        .longest_query_seconds
        .map(|seconds| format!("{seconds}s"))
}

/// What a scope found when it began: the role, the learner and the time limits. They stand again
/// when it ends, so a scope opened inside another one doesn't end the outer one.
#[derive(db::FromRow)]
struct Before {
    role: String,
    learner: String,
    statement_timeout: String,
    lock_timeout: String,
}

async fn enter() -> laravel::Result<Before> {
    let before = db::query!(
        "SELECT current_setting('role') AS role,
                COALESCE(current_setting('app.user_id', true), '') AS learner,
                current_setting('statement_timeout') AS statement_timeout,
                current_setting('lock_timeout') AS lock_timeout"
    )
    .select_as::<Before>()
    .await?
    .into_iter()
    .next()
    .ok_or_else(|| laravel::Error::msg("the database did not say which role the connection has"))?;

    db::query!("SET LOCAL ROLE app_liquidsrs").statement().await?;

    if let Some(longest) = longest_query() {
        db::query!(
            "SELECT set_config('statement_timeout', {longest}, true), set_config('lock_timeout', {longest}, true)"
        )
        .statement()
        .await?;
    }

    Ok(before)
}

/// Lets the rest of the transaction see `user`'s rows. It works inside [`within`] or
/// [`deciding`], which the `web` and `api` route groups run every request in: outside one there
/// is no transaction for the setting to last in, so that fails instead of being lost. A
/// transaction acts as one learner: asking again for the same one changes nothing, and asking
/// for another fails. A scope inside another one acts as the outer one's learner.
pub async fn act_as(user: &User) -> laravel::Result<()> {
    let id = user.id.to_string();
    let (role, acting) =
        db::query!("SELECT current_setting('role'), COALESCE(current_setting('app.user_id', true), '')")
            .select_as::<(String, String)>()
            .await?
            .into_iter()
            .next()
            .unwrap_or_default();

    if role != "app_liquidsrs" {
        return Err(laravel::Error::msg(
            "a learner's rows are read inside a request's database scope: \
             register the route in the web or api group, or call database_scope::within",
        ));
    }
    if acting == id {
        return Ok(());
    }
    if !acting.is_empty() {
        return Err(laravel::Error::msg("this request already acts as another learner"));
    }

    db::query!("SELECT set_config('app.user_id', {id}, true)")
        .statement()
        .await?;

    Ok(())
}

/// Settings made with `SET LOCAL` end with the transaction. A scope inside another one, and every
/// scope in a test, ends before its transaction does, so they are put back by hand.
async fn leave(before: &Before) -> laravel::Result<()> {
    let Before {
        role,
        learner,
        statement_timeout,
        lock_timeout,
    } = before;

    db::query!(
        "SELECT set_config('app.user_id', {learner}, true), set_config('role', {role}, true),
                set_config('statement_timeout', {statement_timeout}, true),
                set_config('lock_timeout', {lock_timeout}, true)"
    )
    .statement()
    .await?;

    Ok(())
}
