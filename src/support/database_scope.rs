//! Row-level security in PostgreSQL decides which rows a request may touch. Every request runs in
//! one transaction as the restricted `app_liquidsrs` role, whatever role the connection logged in
//! with, and sees a learner's rows only once it acts as that learner.

use laravel::db;

use crate::models::User;

/// Runs `work` in one transaction as the restricted role, seeing `user`'s rows when one is given.
/// A transaction that can no longer be used, because a statement in it failed, is rolled back.
pub async fn within<T>(user: Option<&User>, work: impl AsyncFnOnce() -> laravel::Result<T>) -> laravel::Result<T> {
    let mut transaction = db::begin().await?;

    let outcome = transaction
        .scope(async |_| {
            enter().await?;

            if let Some(user) = user {
                act_as(user).await?;
            }

            let outcome = work().await;

            leave().await?;

            Ok(outcome)
        })
        .await;

    match outcome {
        Ok(outcome) => {
            transaction.commit().await?;

            outcome
        }
        Err(error) => {
            transaction.rollback().await?;

            Err(error)
        }
    }
}

async fn enter() -> laravel::Result<()> {
    db::query!("SET LOCAL ROLE app_liquidsrs").statement().await?;

    Ok(())
}

pub async fn act_as(user: &User) -> laravel::Result<()> {
    let id = user.id.to_string();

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

    Ok(())
}
