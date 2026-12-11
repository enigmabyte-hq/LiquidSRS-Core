use laravel::prelude::*;
use serde_json::value::RawValue;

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
    let body: Box<RawValue> = request.json()?;
    let archive: Archive =
        serde_json::from_str(body.get()).map_err(|error| refuse(format!("That isn't a LiquidSRS archive: {error}")))?;
    database_scope::act_as(&user).await?;

    Ok(Json(archives::import(&user, &archive).await?).into_response())
}
