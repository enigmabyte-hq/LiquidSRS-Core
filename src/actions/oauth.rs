//! OAuth 2.1 for assistants, as the MCP authorization spec asks: an assistant registers itself,
//! sends the learner to approve it, and trades the one-time code it gets back, with its PKCE
//! verifier, for an access token and a refresh token. An access token is an ordinary API token,
//! so it lists and revokes like the others.

use laravel::db;
use laravel::model::{create, update};
use laravel::str::Uuid;
use laravel::time::SignedDuration;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::actions::refusals::refuse;
use crate::actions::tokens;
use crate::models::{ApiToken, OAuthClient, OAuthCode, OAuthRefreshToken, User};
use crate::support::agents::{self, MCP_PATH, MCP_V1_PATH};
use crate::support::names::Name;
use crate::support::{accounts, database_scope};

pub const MOST_REDIRECT_URIS: usize = 10;
pub const LONGEST_REDIRECT_URI: usize = 2_000;
pub const LONGEST_STATE: usize = 1_000;
const CODE_LIFETIME: SignedDuration = SignedDuration::from_mins(5);
/// How long a client that no learner approved stays registered.
const UNUSED_CLIENT_LIFETIME: SignedDuration = SignedDuration::from_hours(24);
/// How long a used refresh token is remembered, to notice it being used again.
const USED_REFRESH_TOKEN_LIFETIME: SignedDuration = SignedDuration::from_hours(24 * 30);

/// What an assistant sends to register, as in RFC 7591. Only these fields are read.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Registration {
    #[serde(default)]
    pub client_name: Option<String>,
    #[serde(default)]
    pub redirect_uris: Vec<String>,
}

/// Registers an assistant. Its redirect URIs must each be HTTPS, or HTTP on this machine.
pub async fn register(registration: &Registration) -> laravel::Result<OAuthClient> {
    let name = registration.client_name.as_deref().unwrap_or("Assistant");
    let name = Name::new(name).map_err(|error| refuse(format!("The client name can't be used. {error}")))?;

    if registration.redirect_uris.is_empty() || registration.redirect_uris.len() > MOST_REDIRECT_URIS {
        return Err(refuse(format!(
            "Register between 1 and {MOST_REDIRECT_URIS} redirect URIs."
        )));
    }
    if let Some(uri) = registration.redirect_uris.iter().find(|uri| !is_allowed_redirect(uri)) {
        return Err(refuse(format!(
            "The redirect URI {uri} isn't allowed. Use HTTPS, or HTTP on localhost, with no fragment."
        )));
    }

    forget_unused_clients().await?;

    create!(OAuthClient {
        id: laravel::str::uuid7(),
        name: name.as_str(),
        redirect_uris: laravel::db::Json(registration.redirect_uris.clone()),
    })
    .await
}

/// Removes clients that registered more than [`UNUSED_CLIENT_LIFETIME`] ago and that no learner
/// has approved since. A database function does it, because the application's role sees only one
/// learner's tokens.
async fn forget_unused_clients() -> laravel::Result<()> {
    let now = laravel::now().timestamp();
    let before = now
        .checked_sub(UNUSED_CLIENT_LIFETIME)
        .map_err(|error| laravel::Error::msg(error.to_string()))?;

    db::query!("SELECT forget_unused_oauth_clients({before}, {now})")
        .statement()
        .await?;

    Ok(())
}

/// HTTPS anywhere, or HTTP to this machine for an assistant running on it, with no fragment and
/// no user name or password in the address.
pub fn is_allowed_redirect(uri: &str) -> bool {
    if uri.len() > LONGEST_REDIRECT_URI
        || uri.contains('#')
        || uri.chars().any(|letter| letter.is_whitespace() || letter.is_control())
    {
        return false;
    }

    let (secure, rest) = if let Some(rest) = uri.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = uri.strip_prefix("http://") {
        (false, rest)
    } else {
        return false;
    };
    let authority = rest.split(['/', '?']).next().unwrap_or_default();

    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    if secure {
        return true;
    }

    let host = match authority.strip_prefix('[') {
        Some(bracketed) => bracketed.split(']').next().unwrap_or_default(),
        None => authority.split(':').next().unwrap_or_default(),
    };

    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

/// What the assistant sends when it sends the learner to approve it.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct AuthorizationParams {
    #[serde(default)]
    pub response_type: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub redirect_uri: Option<String>,
    #[serde(default)]
    pub code_challenge: Option<String>,
    #[serde(default)]
    pub code_challenge_method: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub resource: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

/// A request a learner can approve.
#[derive(Clone, Debug)]
pub struct AuthorizationRequest {
    pub client: OAuthClient,
    pub redirect_uri: String,
    pub code_challenge: String,
    pub state: Option<String>,
    pub resource: String,
}

/// Why a request can't be approved. When the client or its redirect URI is unknown, the learner
/// is told and nothing is redirected; otherwise the assistant hears the error at its redirect URI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rejection {
    Shown(String),
    Redirected(String),
}

pub async fn authorization_request(
    params: &AuthorizationParams,
) -> laravel::Result<Result<AuthorizationRequest, Rejection>> {
    let client = match params.client_id.as_deref().and_then(|id| Uuid::parse_str(id).ok()) {
        Some(id) => OAuthClient::find(id).await?,
        None => None,
    };
    let Some(client) = client else {
        return Ok(Err(Rejection::Shown(
            "This assistant isn't registered with this server. Connect it again from the assistant.".to_owned(),
        )));
    };
    let Some(redirect_uri) = params
        .redirect_uri
        .clone()
        .filter(|uri| client.redirect_uris.0.iter().any(|registered| registered == uri))
    else {
        return Ok(Err(Rejection::Shown(
            "The assistant asked to come back to an address it didn't register.".to_owned(),
        )));
    };

    let state = params.state.clone().filter(|state| !state.is_empty());
    let back = |error: &str, description: &str| {
        Ok(Err(Rejection::Redirected(with_query(
            &redirect_uri,
            &[
                ("error", Some(error)),
                ("error_description", Some(description)),
                ("state", state.as_deref()),
                ("iss", Some(&agents::base_url())),
            ],
        ))))
    };

    if params.response_type.as_deref() != Some("code") {
        return back("unsupported_response_type", "Only the code response type is supported.");
    }
    if params.code_challenge_method.as_deref() != Some("S256") {
        return back("invalid_request", "PKCE with the S256 method is required.");
    }
    let Some(code_challenge) = params
        .code_challenge
        .clone()
        .filter(|challenge| is_challenge(challenge))
    else {
        return back("invalid_request", "The code challenge must be 43 base64url characters.");
    };
    if state.as_ref().is_some_and(|state| state.len() > LONGEST_STATE) {
        return back("invalid_request", "The state is too long.");
    }
    let Some(resource) = canonical_resource(params.resource.as_deref()) else {
        return back(
            "invalid_target",
            "This server only issues tokens for its own MCP server.",
        );
    };

    Ok(Ok(AuthorizationRequest {
        client,
        redirect_uri,
        code_challenge,
        state,
        resource,
    }))
}

/// The MCP server a token is for: this one, named by any of the addresses it answers at. Tokens
/// already issued name version 1, so every token keeps naming it.
fn canonical_resource(requested: Option<&str>) -> Option<String> {
    let base = agents::base_url();
    let ours = format!("{base}{MCP_V1_PATH}");

    match requested.map(|resource| resource.trim_end_matches('/')) {
        None => Some(ours),
        Some(resource) if resource == ours || resource == format!("{base}{MCP_PATH}") || resource == base => Some(ours),
        Some(_) => None,
    }
}

fn is_challenge(text: &str) -> bool {
    text.len() == 43
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn is_verifier(text: &str) -> bool {
    (43..=128).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~'))
}

/// The learner approved: a one-time code for the assistant, and where to send the learner with it.
pub async fn approve(user: &User, request: &AuthorizationRequest) -> laravel::Result<String> {
    let code = laravel::str::random(43);

    OAuthCode::query()
        .filter(OAuthCode::user_id.eq(user.id) & OAuthCode::expires_at.lt(laravel::now()))
        .delete()
        .await?;

    create!(OAuthCode {
        user_id: user.id,
        client_id: request.client.id,
        code_hash: hash(&code),
        redirect_uri: request.redirect_uri.as_str(),
        code_challenge: request.code_challenge.as_str(),
        resource: request.resource.as_str(),
        expires_at: laravel::now()
            .timestamp()
            .checked_add(CODE_LIFETIME)
            .map_err(|error| laravel::Error::msg(error.to_string()))?,
    })
    .await?;

    Ok(with_query(
        &request.redirect_uri,
        &[
            ("code", Some(&code)),
            ("state", request.state.as_deref()),
            ("iss", Some(&agents::base_url())),
        ],
    ))
}

/// The learner said no: where to send them, telling the assistant so.
pub fn deny(request: &AuthorizationRequest) -> String {
    with_query(
        &request.redirect_uri,
        &[
            ("error", Some("access_denied")),
            ("state", request.state.as_deref()),
            ("iss", Some(&agents::base_url())),
        ],
    )
}

/// What the token endpoint takes, from a form body.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct TokenParams {
    #[serde(default)]
    pub grant_type: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub redirect_uri: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub code_verifier: Option<String>,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub resource: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
}

/// An error the token endpoint answers with, as RFC 6749 names them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenError {
    pub error: &'static str,
    pub description: String,
}

fn token_error(error: &'static str, description: impl Into<String>) -> TokenError {
    TokenError {
        error,
        description: description.into(),
    }
}

/// Answers the token endpoint: trades a code or a refresh token for new tokens.
pub async fn token(params: &TokenParams) -> laravel::Result<Result<Tokens, TokenError>> {
    let Some(client_id) = params.client_id.as_deref().and_then(|id| Uuid::parse_str(id).ok()) else {
        return Ok(Err(token_error(
            "invalid_client",
            "Send the client_id this server gave the assistant.",
        )));
    };

    match params.grant_type.as_deref() {
        Some("authorization_code") => redeem_code(params, client_id).await,
        Some("refresh_token") => refresh(params, client_id).await,
        _ => Ok(Err(token_error(
            "unsupported_grant_type",
            "Use authorization_code or refresh_token.",
        ))),
    }
}

async fn redeem_code(params: &TokenParams, client_id: Uuid) -> laravel::Result<Result<Tokens, TokenError>> {
    let (Some(code), Some(verifier)) = (params.code.as_deref(), params.code_verifier.as_deref()) else {
        return Ok(Err(token_error(
            "invalid_request",
            "Send the code and its code_verifier.",
        )));
    };

    let code_hash = hash(code);
    // Taken before it is checked, so a code works once whatever the outcome.
    let taken = database_scope::within(None, async || {
        Ok(db::query!("SELECT * FROM take_oauth_code({code_hash})")
            .select_as::<OAuthCode>()
            .await?
            .into_iter()
            .next())
    })
    .await?;

    let Some(taken) = taken else {
        return Ok(Err(token_error(
            "invalid_grant",
            "The code is unknown or already used.",
        )));
    };
    let invalid = |description: &str| Ok(Err(token_error("invalid_grant", description)));

    if taken.expires_at < laravel::now().timestamp() {
        return invalid("The code has expired.");
    }
    if taken.client_id != client_id {
        return invalid("The code was issued to another client.");
    }
    if params.redirect_uri.as_deref() != Some(taken.redirect_uri.as_str()) {
        return invalid("The redirect_uri isn't the one the code was issued for.");
    }
    if !is_verifier(verifier) || base64url(&Sha256::digest(verifier)) != taken.code_challenge {
        return invalid("The code_verifier doesn't match the code challenge.");
    }
    if params.resource.is_some()
        && canonical_resource(params.resource.as_deref()).as_deref() != Some(taken.resource.as_str())
    {
        return Ok(Err(token_error(
            "invalid_target",
            "The code was issued for another resource.",
        )));
    }

    let Some(user) = accounts::find(taken.user_id).await? else {
        return invalid("The learner's account is gone.");
    };

    database_scope::within(Some(&user), async || issue(&user, client_id, &taken.resource).await).await
}

async fn refresh(params: &TokenParams, client_id: Uuid) -> laravel::Result<Result<Tokens, TokenError>> {
    let Some(plain_text) = params.refresh_token.as_deref() else {
        return Ok(Err(token_error("invalid_request", "Send the refresh_token.")));
    };
    let token_hash = hash(plain_text);
    let owner = database_scope::within(None, async || {
        Ok(db::query!("SELECT oauth_refresh_token_owner({token_hash})")
            .select_as::<Option<i64>>()
            .await?
            .into_iter()
            .flatten()
            .next())
    })
    .await?;
    let user = match owner {
        Some(id) => accounts::find(id.unsigned_abs()).await?,
        None => None,
    };
    let Some(user) = user else {
        return Ok(Err(token_error("invalid_grant", "The refresh token is unknown.")));
    };

    database_scope::within(Some(&user), async || {
        let Some(mut refresh_token) = OAuthRefreshToken::query()
            .filter(OAuthRefreshToken::token_hash.eq(&token_hash))
            .lock_for_update()
            .first()
            .await?
        else {
            return Ok(Err(token_error("invalid_grant", "The refresh token is unknown.")));
        };

        if refresh_token.client_id != client_id {
            return Ok(Err(token_error(
                "invalid_grant",
                "The refresh token was issued to another client.",
            )));
        }
        if refresh_token.used_at.is_some() {
            // A refresh token used twice may have been copied, so the assistant signs in again.
            revoke_client(&user, client_id).await?;

            return Ok(Err(token_error(
                "invalid_grant",
                "The refresh token was already used. Sign in again.",
            )));
        }

        let resource = refresh_token.resource.clone();
        let replaced = refresh_token.api_token_id;

        update!(refresh_token {
            used_at: laravel::now(),
        })
        .await?;

        if let Some(api_token_id) = replaced {
            tokens::revoke(&user, api_token_id).await?;
        }

        let long_ago = laravel::now()
            .timestamp()
            .checked_sub(USED_REFRESH_TOKEN_LIFETIME)
            .map_err(|error| laravel::Error::msg(error.to_string()))?;
        OAuthRefreshToken::query()
            .filter(
                OAuthRefreshToken::user_id.eq(user.id)
                    & OAuthRefreshToken::client_id.eq(client_id)
                    & OAuthRefreshToken::used_at.lt(long_ago),
            )
            .delete()
            .await?;

        issue(&user, client_id, &resource).await
    })
    .await
}

/// Revokes every token the learner gave this client.
async fn revoke_client(user: &User, client_id: Uuid) -> laravel::Result<()> {
    ApiToken::query()
        .filter(ApiToken::user_id.eq(user.id) & ApiToken::oauth_client_id.eq(client_id))
        .delete()
        .await?;
    OAuthRefreshToken::query()
        .filter(OAuthRefreshToken::user_id.eq(user.id) & OAuthRefreshToken::client_id.eq(client_id))
        .delete()
        .await?;

    Ok(())
}

async fn issue(user: &User, client_id: Uuid, resource: &str) -> laravel::Result<Result<Tokens, TokenError>> {
    let Some(client) = OAuthClient::find(client_id).await? else {
        return Ok(Err(token_error(
            "invalid_client",
            "The client is no longer registered.",
        )));
    };
    let name = Name::new(&client.name).map_err(|error| laravel::Error::msg(error.to_string()))?;

    let (api_token, access_token) = match tokens::issue_to_client(user, &name, client_id).await {
        Ok(issued) => issued,
        Err(error) => match crate::actions::Refusal::of(&error) {
            Some(refusal) => return Ok(Err(token_error("invalid_grant", refusal.message()))),
            None => return Err(error),
        },
    };

    let refresh_token = laravel::str::random(48);

    create!(OAuthRefreshToken {
        user_id: user.id,
        client_id,
        api_token_id: Some(api_token.id),
        token_hash: hash(&refresh_token),
        resource,
    })
    .await?;

    Ok(Ok(Tokens {
        access_token,
        refresh_token,
    }))
}

fn hash(secret: &str) -> String {
    hex::encode(Sha256::digest(secret))
}

/// Base64url without padding, as PKCE's S256 method writes a challenge.
pub fn base64url(bytes: &[u8]) -> String {
    base64(
        bytes,
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_",
        false,
    )
}

/// Standard base64 with padding, as a content security policy writes a hash.
pub fn base64_standard(bytes: &[u8]) -> String {
    base64(
        bytes,
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/",
        true,
    )
}

fn base64(bytes: &[u8], alphabet: &[u8; 64], padded: bool) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3).saturating_mul(4));

    for chunk in bytes.chunks(3) {
        let [a, b, c] = [chunk.first(), chunk.get(1), chunk.get(2)].map(|byte| byte.copied().unwrap_or(0));
        let bits = u32::from_be_bytes([0, a, b, c]);
        let sextets = [18, 12, 6, 0].map(|shift| (bits >> shift) & 0x3f);
        let letters = chunk.len().saturating_add(1);

        for sextet in sextets.iter().take(letters) {
            text.extend(alphabet.get(*sextet as usize).map(|&letter| char::from(letter)));
        }
        if padded {
            text.extend(std::iter::repeat_n('=', 4usize.saturating_sub(letters)));
        }
    }

    text
}

/// `uri` with these parameters added to its query, each value percent-encoded.
fn with_query(uri: &str, parameters: &[(&str, Option<&str>)]) -> String {
    let mut out = uri.to_owned();
    let mut separator = if uri.contains('?') { '&' } else { '?' };

    for (name, value) in parameters {
        let Some(value) = value else {
            continue;
        };

        out.push(separator);
        out.push_str(name);
        out.push('=');
        for byte in value.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                out.push(char::from(byte));
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        separator = '&';
    }

    out
}

impl AuthorizationRequest {
    /// The host the learner goes back to, to show on the approval page.
    pub fn redirect_host(&self) -> &str {
        let rest = self
            .redirect_uri
            .split_once("://")
            .map_or(self.redirect_uri.as_str(), |(_, rest)| rest);

        rest.split(['/', '?']).next().unwrap_or(rest)
    }

    /// The origin the approval form may hand the learner on to.
    pub fn redirect_origin(&self) -> String {
        let scheme = self
            .redirect_uri
            .split_once("://")
            .map_or("https", |(scheme, _)| scheme);

        format!("{scheme}://{}", self.redirect_host())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_matches_the_pkce_example() {
        // RFC 7636, appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";

        assert_eq!(
            base64url(&Sha256::digest(verifier)),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
        assert_eq!(base64_standard(b"fo"), "Zm8=");
        assert_eq!(base64_standard(b"f"), "Zg==");
        assert_eq!(base64_standard(&[0xfb, 0xff]), "+/8=");
    }

    #[test]
    fn redirect_uris_are_https_or_this_machine() {
        for allowed in [
            "https://claude.ai/api/mcp/auth_callback",
            "http://localhost:6274/oauth/callback",
            "http://127.0.0.1:33418",
            "http://[::1]:8080/cb",
            "https://example.com/cb?x=1",
        ] {
            assert!(is_allowed_redirect(allowed), "{allowed}");
        }
        for refused in [
            "http://example.com/cb",
            "http://localhost.example.com/cb",
            "https://example.com/cb#frag",
            "https://user@example.com/cb",
            "javascript:alert(1)",
            "myapp://callback",
            "https:///nohost",
            "https://exa mple.com",
            "",
        ] {
            assert!(!is_allowed_redirect(refused), "{refused}");
        }
    }

    #[test]
    fn query_values_are_percent_encoded() {
        assert_eq!(
            with_query(
                "https://a.example/cb?x=1",
                &[("state", Some("a b&c")), ("none", None), ("code", Some("Z9-_.~"))]
            ),
            "https://a.example/cb?x=1&state=a%20b%26c&code=Z9-_.~"
        );
    }
}
