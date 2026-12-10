//! Row-level security in PostgreSQL decides which rows a request may touch. Every request runs in
//! one transaction as the restricted `app_liquidsrs` role, whatever role the connection logged in
//! with, and sees a learner's rows only once it acts as that learner.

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
            enter().await?;

            if let Some(user) = user {
                act_as(user).await?;
            }

            let outcome = work().await;

            leave().await?;

            outcome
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

fn longest_query() -> Option<String> {
    laravel::config()
        .section::<Limits>()
        .longest_query_seconds
        .map(|seconds| format!("{seconds}s"))
}

async fn enter() -> laravel::Result<()> {
    db::query!("SET LOCAL ROLE app_liquidsrs").statement().await?;

    if let Some(longest) = longest_query() {
        db::query!(
            "SELECT set_config('statement_timeout', {longest}, true), set_config('lock_timeout', {longest}, true)"
        )
        .statement()
        .await?;
    }

    Ok(())
}

/// Lets the rest of the transaction see `user`'s rows. A transaction acts as one learner: asking
/// again for the same one changes nothing, and asking for another fails.
pub async fn act_as(user: &User) -> laravel::Result<()> {
    let id = user.id.to_string();
    let acting = db::query!("SELECT COALESCE(current_setting('app.user_id', true), '')")
        .scalar::<String>()
        .await?
        .unwrap_or_default();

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

/// Settings made with `SET LOCAL` end with the transaction. Tests wrap every request in one
/// outer transaction, so the scope is also cleared by hand.
async fn leave() -> laravel::Result<()> {
    db::query!("SELECT set_config('app.user_id', '', true)")
        .statement()
        .await?;
    db::query!("RESET ROLE").statement().await?;

    if longest_query().is_some() {
        db::query!("SET LOCAL statement_timeout TO DEFAULT").statement().await?;
        db::query!("SET LOCAL lock_timeout TO DEFAULT").statement().await?;
    }

    Ok(())
}
