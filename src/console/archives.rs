use std::fs;

use laravel::console::{Console, command};

use super::learner;
use crate::actions::Refusal;
use crate::actions::archives::{self, Archive};
use crate::support::database_scope;

/// Write a learner's archive: every deck, card and review, as JSON another LiquidSRS server can
/// import.
#[command("archive:export")]
pub async fn export_archive(
    /// The learner's email address.
    email: String,
    /// The file to write. Without one, the archive goes to standard output.
    path: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let Some(user) = learner(&email, console).await? else {
        return Ok(1);
    };

    let archive = database_scope::within(Some(&user), async || archives::export(&user).await).await?;
    let json = serde_json::to_string_pretty(&archive)?;

    match path {
        Some(path) => {
            fs::write(&path, json).map_err(|error| laravel::Error::msg(format!("Couldn't write {path}: {error}")))?;
            console.success(format!("Wrote {}'s archive to {path}.", user.email));
        }
        None => console.line(json),
    }

    Ok(0)
}

/// Import an archive into a learner's account. Decks, cards and reviews the learner already has
/// are left as they are.
#[command("archive:import")]
pub async fn import_archive(
    /// The learner's email address.
    email: String,
    /// The archive file.
    path: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    let Some(user) = learner(&email, console).await? else {
        return Ok(1);
    };

    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            console.error(format!("Couldn't read {path}: {error}"));

            return Ok(1);
        }
    };
    let archive: Archive = match serde_json::from_str(&text) {
        Ok(archive) => archive,
        Err(error) => {
            console.error(format!("{path} isn't a LiquidSRS archive: {error}"));

            return Ok(1);
        }
    };

    let imported = match database_scope::within(Some(&user), async || archives::import(&user, &archive).await).await {
        Ok(imported) => imported,
        Err(error) => match Refusal::of(&error) {
            Some(refusal) => {
                console.error(refusal.message());

                return Ok(1);
            }
            None => return Err(error),
        },
    };

    console.success(format!(
        "Imported {} decks, {} cards and {} reviews for {}; changed {} and deleted {}.",
        imported.decks, imported.cards, imported.reviews, user.email, imported.updated, imported.deleted
    ));

    Ok(0)
}
