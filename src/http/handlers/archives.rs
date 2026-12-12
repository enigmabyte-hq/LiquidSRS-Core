use laravel::prelude::*;

use crate::actions::archives::{self, Archive};
use crate::actions::refusals::refuse;
use crate::http::middleware::SyncingLearner;
use crate::models::User;

/// The learner's archive, for another server they sync with.
pub async fn show(request: Request) -> laravel::Result<Response> {
    let user = syncing_learner(&request)?;

    Ok(Json(archives::export(&user).await?).into_response())
}

/// Imports an archive from another server the learner syncs with, and says what it changed.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let user = syncing_learner(&request)?;
    // As sent, before input middleware trims strings or turns an empty one into null.
    let body = request.content().map(|bytes| bytes.as_ref()).unwrap_or_default();
    let archive: Archive =
        serde_json::from_slice(body).map_err(|error| refuse(format!("That isn't a LiquidSRS archive: {error}")))?;

    Ok(Json(archives::import(&user, &archive).await?).into_response())
}

/// The learner `require_learners_own_token` let through.
fn syncing_learner(request: &Request) -> laravel::Result<User> {
    request
        .extension::<SyncingLearner>()
        .map(|learner| learner.0.clone())
        .ok_or_else(|| laravel::Error::msg("the archive routes run behind require_learners_own_token"))
}
