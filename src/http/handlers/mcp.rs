use laravel::prelude::*;

use crate::http::bearer;
use crate::mcp;
use crate::models::ApiToken;

pub async fn store(request: Request) -> laravel::Result<Response> {
    let Some(user) = bearer::learner(&request).await? else {
        return Ok(bearer::unauthorized_at(request.path()));
    };

    let token_hash = ApiToken::hash(request.bearer_token().unwrap_or_default());

    Ok(mcp::service(user, token_hash)?
        .handle(request.into_http())
        .await
        .into_response())
}
