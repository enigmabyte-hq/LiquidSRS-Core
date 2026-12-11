//! Personal access tokens, which assistants send as bearer tokens.

use laravel::model::create;
use laravel::str::Uuid;

use crate::actions::refusals::{Limit, over};
use crate::models::{ApiToken, User};
use crate::support::counts;
use crate::support::names::Name;

pub const MOST_TOKENS: u64 = 100;

/// Create a token for the learner. Only its hash is stored, so the plain text is returned once.
pub async fn issue(user: &User, name: &Name) -> laravel::Result<(ApiToken, String)> {
    issue_with(user, name, None).await
}

#[cfg(feature = "oauth")]
/// Like [`issue`], for the OAuth client the learner approved.
pub(crate) async fn issue_to_client(user: &User, name: &Name, client_id: Uuid) -> laravel::Result<(ApiToken, String)> {
    issue_with(user, name, Some(client_id)).await
}

async fn issue_with(user: &User, name: &Name, oauth_client_id: Option<Uuid>) -> laravel::Result<(ApiToken, String)> {
    counts::hold(user.id).await?;

    if ApiToken::query().filter(ApiToken::user_id.eq(user.id)).count().await? >= MOST_TOKENS {
        return Err(over(
            Limit::Tokens,
            format!("A learner may have up to {MOST_TOKENS} tokens. Revoke one that is no longer used."),
        ));
    }

    let plain_text = format!("{}{}", ApiToken::PREFIX, laravel::str::random(48));
    let token = create!(ApiToken {
        user_id: user.id,
        name: name.as_str(),
        token_hash: ApiToken::hash(&plain_text),
        oauth_client_id,
    })
    .await?;

    Ok((token, plain_text))
}

/// The learner's tokens, newest first.
pub async fn list(user: &User) -> laravel::Result<Vec<ApiToken>> {
    ApiToken::query()
        .filter(ApiToken::user_id.eq(user.id))
        .order_by(ApiToken::id.desc())
        .get()
        .await
}

/// Revoke one of the learner's tokens. Says whether there was such a token.
pub async fn revoke(user: &User, token_id: u64) -> laravel::Result<bool> {
    let revoked = ApiToken::query()
        .filter(ApiToken::id.eq(token_id) & ApiToken::user_id.eq(user.id))
        .delete()
        .await?;

    Ok(revoked > 0)
}
