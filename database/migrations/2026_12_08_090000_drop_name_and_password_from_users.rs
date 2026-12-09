use laravel::db::{self, Transaction};

/// People no longer give a name or a password: an account is an email address. No release with
/// either has shipped, so the columns go now. A database that already dropped them is left as it is.
pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!("ALTER TABLE users DROP COLUMN IF EXISTS name, DROP COLUMN IF EXISTS password")
        .unprepared()
        .await?;

    Ok(())
}
