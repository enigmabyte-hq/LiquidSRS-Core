use laravel::prelude::*;

use crate::http::bearer;
use crate::mcp;

pub async fn store(request: Request) -> laravel::Result<Response> {
    let Some(user) = bearer::learner(&request).await? else {
        return Ok(bearer::unauthorized());
    };

    Ok(mcp::service(user)?.handle(request.into_http()).await.into_response())
}
