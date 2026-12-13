use laravel::db;
use laravel::prelude::*;
use serde_json::json;

use crate::models::{ApiToken, User};
use crate::support::{accounts, agents, database_scope};

/// The learner whose token the request carries as a bearer token. A token is looked up by a
/// database function, because the application's role can only read the tokens of the learner it
/// is acting as.
pub async fn learner(request: &Request) -> laravel::Result<Option<User>> {
    let Some(plain_text) = request.bearer_token() else {
        return Ok(None);
    };
    let hash = ApiToken::hash(plain_text);

    let owner = database_scope::within(None, async || {
        database_scope::report_login_once().await;

        Ok(db::query!("SELECT authenticate_api_token({hash})")
            .select_as::<Option<i64>>()
            .await?
            .into_iter()
            .flatten()
            .next())
    })
    .await?;

    match owner {
        Some(id) => accounts::find(id.unsigned_abs()).await,
        None => Ok(None),
    }
}

/// Whether the request's token is one an assistant got by signing in for `owner`, which is for
/// the MCP server only. The caller is acting as `owner`.
pub async fn is_an_assistants(request: &Request, owner: &User) -> laravel::Result<bool> {
    let Some(plain_text) = request.bearer_token() else {
        return Ok(false);
    };

    ApiToken::query()
        .filter(
            ApiToken::user_id.eq(owner.id)
                & ApiToken::token_hash.eq(ApiToken::hash(plain_text))
                & ApiToken::oauth_client_id.is_not_null(),
        )
        .exists()
        .await
}

/// The answer to an assistant's token where only a token the learner made themselves is taken.
pub fn not_for_assistants() -> Response {
    Json(json!({
        "error": "forbidden",
        "message": "An assistant's token is for the MCP server. Sync with a token made on the tokens page or with tokens:create.",
    }))
    .with_status(StatusCode::FORBIDDEN)
    .into_response()
}

/// The answer to a request without a token this server knows.
pub fn unauthorized() -> Response {
    unauthorized_at("")
}

/// The same answer for the MCP server at `path`, pointing at the metadata that names that address.
pub fn unauthorized_at(path: &str) -> Response {
    Json(json!({ "error": "unauthorized", "message": "Send a LiquidSRS token as a bearer token." }))
        .with_status(StatusCode::UNAUTHORIZED)
        .with_header(
            "www-authenticate",
            format!(
                r#"Bearer realm="LiquidSRS", resource_metadata="{}{}{path}""#,
                agents::base_url(),
                agents::PROTECTED_RESOURCE
            ),
        )
}
