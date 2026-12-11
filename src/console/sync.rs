use laravel::console::{Console, command};

use super::learner;
use crate::actions::Refusal;
use crate::actions::sync::{self, DEFAULT_SERVER};

/// Link a learner's account to another LiquidSRS server, such as liquidsrs.com, to sync with it.
/// Asks for a token the learner made on that server, or reads it from `SYNC_TOKEN`.
#[command("sync:link")]
pub async fn link_sync(
    /// The learner's email address here.
    email: String,
    /// The other server's address.
    #[arg(long, default_value = DEFAULT_SERVER)]
    server: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    let Some(user) = learner(&email, console).await? else {
        return Ok(1);
    };
    let token = match std::env::var("SYNC_TOKEN") {
        Ok(token) if !token.trim().is_empty() => token,
        _ => console.password("Token from the other server").required(true).await?,
    };

    match sync::link(&user, &server, &token).await {
        Ok(link) => {
            console.success(format!(
                "{} now syncs with {}. Run `sync {}` to sync.",
                user.email, link.url, user.email
            ));

            Ok(0)
        }
        Err(error) => {
            say_refusal(error, console)?;

            Ok(1)
        }
    }
}

/// Sync a learner's account with the server it is linked to: what each side has that the other
/// doesn't is added, deletes reach both, and a deck or card changed on both keeps the later change.
#[command("sync")]
pub async fn sync_account(
    /// The learner's email address.
    email: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    let Some(user) = learner(&email, console).await? else {
        return Ok(1);
    };

    let synced = match sync::run(&user).await {
        Ok(Some(synced)) => synced,
        Ok(None) => {
            console.error(format!(
                "{} isn't linked to a server. Run `sync:link {}` first.",
                user.email, user.email
            ));

            return Ok(1);
        }
        Err(error) => {
            say_refusal(error, console)?;

            return Ok(1);
        }
    };

    for (side, imported) in [("Here", synced.here), ("There", synced.there)] {
        console.line(format!(
            "{side}: {} decks, {} cards and {} reviews added, {} changed, {} deleted.",
            imported.decks, imported.cards, imported.reviews, imported.updated, imported.deleted
        ));
    }
    console.success(format!("Synced {}.", user.email));

    Ok(0)
}

/// Says why an action refused, or hands back an error that isn't a refusal.
fn say_refusal(error: laravel::Error, console: &mut Console) -> laravel::Result<()> {
    match Refusal::of(&error) {
        Some(refusal) => {
            console.error(refusal.message());

            Ok(())
        }
        None => Err(error),
    }
}
