//! Stamps what a learner's cards and subskills were made with, so a later review can tell which
//! Core version, model and client made them.

use std::collections::HashMap;

use laravel::db;

use crate::actions::archives::ArchivedOrigin;
use crate::models::Origin;
use crate::support::names::Name;

/// The version of Core this server runs.
pub(crate) const CORE_VERSION: &str = env!("CARGO_PKG_VERSION");
/// The commit this server was built from, or "" when the build couldn't find it.
pub(crate) const CORE_COMMIT: &str = env!("LIQUIDSRS_COMMIT");

pub(crate) const LONGEST_MODEL: usize = 100;
const LONGEST_VERSION: usize = 50;

/// Who saved something: the model an assistant reported and the client it signed in with. The
/// default is a person on a page, or an import.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Maker {
    model: String,
    client: String,
}

impl Maker {
    /// `model` as an assistant reported it, trimmed and in lower case, and the name of the client
    /// its token was issued to.
    pub(crate) fn new(model: Option<&str>, client: Option<String>) -> Result<Self, String> {
        let model = model.map(str::trim).unwrap_or_default();

        if model.chars().count() > LONGEST_MODEL || !model.chars().all(|char| char.is_ascii_graphic() || char == ' ') {
            return Err(format!(
                "`model` is the id of the model writing this, such as claude-haiku-5-5: up to {LONGEST_MODEL} \
printable ASCII characters."
            ));
        }
        // A family name alone, like "Haiku", can't tell one version from a much better one.
        if !model.is_empty() && !model.chars().any(|char| char.is_ascii_digit()) {
            return Err(format!(
                "`model` needs your full model id with its version, such as claude-haiku-5-5, not `{model}`."
            ));
        }

        Ok(Self {
            model: model.to_ascii_lowercase(),
            client: client.unwrap_or_default(),
        })
    }
}

/// The learner's origin row for `maker` on this build, made the first time it is needed.
pub(crate) async fn stamp(user_id: u64, maker: &Maker) -> laravel::Result<u64> {
    row(user_id, CORE_VERSION, CORE_COMMIT, &maker.model, &maker.client).await
}

/// The learner's origin row for a stamp another server wrote into an archive.
pub(crate) async fn imported(user_id: u64, origin: &ArchivedOrigin) -> laravel::Result<u64> {
    row(
        user_id,
        &origin.core_version,
        &origin.core_commit,
        &origin.model,
        &origin.client,
    )
    .await
}

/// Says what is wrong with a stamp in an archive.
pub(crate) fn problem(origin: &ArchivedOrigin) -> Option<&'static str> {
    let version = origin.core_version.chars().count();
    let fits = (1..=LONGEST_VERSION).contains(&version)
        && (origin.core_commit.is_empty() || is_commit(&origin.core_commit))
        && origin.model.chars().count() <= LONGEST_MODEL
        && origin.client.chars().count() <= Name::LONGEST
        && [&origin.core_version, &origin.model, &origin.client]
            .iter()
            .all(|text| !text.contains('\0'));

    (!fits).then_some("A card's origin has a Core version, commit, model or client that can't be stored.")
}

fn is_commit(text: &str) -> bool {
    text.len() == 40
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

async fn row(user_id: u64, core_version: &str, core_commit: &str, model: &str, client: &str) -> laravel::Result<u64> {
    db::query!(
        "INSERT INTO origins (user_id, core_version, core_commit, model, client, created_at)
         VALUES ({user_id}, {core_version}, {core_commit}, {model}, {client}, now())
         ON CONFLICT (user_id, core_version, core_commit, model, client) DO NOTHING"
    )
    .statement()
    .await?;

    let origin = Origin::query()
        .filter(
            Origin::user_id.eq(user_id)
                & Origin::core_version.eq(core_version)
                & Origin::core_commit.eq(core_commit)
                & Origin::model.eq(model)
                & Origin::client.eq(client),
        )
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("an origin row was just written"))?;

    Ok(origin.id)
}

/// The stamps of the learner's origins, by id.
pub(crate) async fn archived(user_id: u64) -> laravel::Result<HashMap<u64, ArchivedOrigin>> {
    Ok(Origin::query()
        .filter(Origin::user_id.eq(user_id))
        .get()
        .await?
        .into_iter()
        .map(|origin| {
            (
                origin.id,
                ArchivedOrigin {
                    core_version: origin.core_version,
                    core_commit: origin.core_commit,
                    model: origin.model,
                    client: origin.client,
                },
            )
        })
        .collect())
}
