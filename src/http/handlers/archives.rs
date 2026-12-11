use laravel::prelude::*;

use crate::actions::archives::{self, Archive};
use crate::actions::refusals::refuse;
use crate::http::bearer;
use crate::support::database_scope;

/// The learner's archive, for another server they sync with.
pub async fn show(request: Request) -> laravel::Result<Response> {
    let Some(user) = bearer::learner(&request).await? else {
        return Ok(bearer::unauthorized());
    };
    database_scope::act_as(&user).await?;

    Ok(Json(archives::export(&user).await?).into_response())
}

/// Imports an archive from another server the learner syncs with, and says what it changed.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let Some(user) = bearer::learner(&request).await? else {
        return Ok(bearer::unauthorized());
    };
    // As sent, before input middleware trims strings or turns an empty one into null.
    let body = request.content().map(|bytes| bytes.as_ref()).unwrap_or_default();
    let archive: Archive =
        serde_json::from_slice(body).map_err(|error| refuse(format!("That isn't a LiquidSRS archive: {error}")))?;
    database_scope::act_as(&user).await?;

    Ok(Json(archives::import(&user, &archive).await?).into_response())
}
