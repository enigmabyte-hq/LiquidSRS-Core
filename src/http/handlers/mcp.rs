use laravel::prelude::*;
use laravel::rate_limit::{self, Limit};

use crate::http::bearer;
use crate::mcp;
use crate::models::ApiToken;

/// Requests without a token this server knows are counted by address, and a learner's by learner:
/// behind a proxy every learner can arrive from one address. Tool calls have a limit of their own
/// in `Limits`, which the tools answer for.
const UNKNOWN_PER_MINUTE: u32 = 120;
const REQUESTS_PER_MINUTE: u32 = 600;

pub async fn store(request: Request) -> laravel::Result<Response> {
    let Some(user) = bearer::learner(&request).await? else {
        let key = format!("mcp-unknown:{}", request.ip_network());
        rate_limit::attempt(&key, Limit::per_minute(UNKNOWN_PER_MINUTE)).await??;

        return Ok(bearer::unauthorized_at(request.path()));
    };

    let key = format!("mcp-requests:{}", user.id);
    rate_limit::attempt(&key, Limit::per_minute(REQUESTS_PER_MINUTE)).await??;

    let token_hash = ApiToken::hash(request.bearer_token().unwrap_or_default());

    Ok(mcp::service(user, token_hash)?
        .handle(request.into_http())
        .await
        .into_response())
}
