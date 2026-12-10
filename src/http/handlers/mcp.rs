use laravel::db;
use laravel::prelude::*;
use serde_json::json;

use crate::mcp;
use crate::models::{ApiToken, User};
use crate::support::{accounts, agents, database_scope};

pub async fn store(request: Request) -> laravel::Result<Response> {
    let Some(user) = authenticate(&request).await? else {
        return Ok(
            Json(json!({ "error": "unauthorized", "message": "Send a LiquidSRS token as a bearer token." }))
                .with_status(StatusCode::UNAUTHORIZED)
                .with_header(
                    "www-authenticate",
                    format!(
                        r#"Bearer realm="LiquidSRS", resource_metadata="{}/.well-known/oauth-protected-resource""#,
                        agents::base_url()
                    ),
                ),
        );
    };

    Ok(mcp::service(user)?.handle(request.into_http()).await.into_response())
}

/// A token is looked up by a database function, because the application's role can only read
/// the tokens of the learner it is acting as.
async fn authenticate(request: &Request) -> laravel::Result<Option<User>> {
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
