use laravel::db::Json;
use laravel::model::model;
use laravel::str::Uuid;
use laravel::time::Timestamp;

/// An assistant that registered itself to sign learners in with OAuth.
#[model(table = "oauth_clients")]
pub struct OAuthClient {
    pub id: Uuid,
    pub name: String,
    pub redirect_uris: Json<Vec<String>>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// What a learner's approval gives an assistant: a code it trades once for tokens.
#[model(table = "oauth_codes")]
pub struct OAuthCode {
    pub id: u64,
    pub user_id: u64,
    pub client_id: Uuid,
    #[serde(skip)]
    pub code_hash: String,
    pub redirect_uri: String,
    pub code_challenge: String,
    pub resource: String,
    pub expires_at: Timestamp,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Trades for a new access token and a new refresh token, once.
#[model(table = "oauth_refresh_tokens")]
pub struct OAuthRefreshToken {
    pub id: u64,
    pub user_id: u64,
    pub client_id: Uuid,
    pub api_token_id: Option<u64>,
    #[serde(skip)]
    pub token_hash: String,
    pub resource: String,
    pub used_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A code the learner asked for on the server's own terminal, to sign in with on the approval page.
#[model(table = "login_codes")]
pub struct LoginCode {
    pub id: u64,
    pub user_id: u64,
    #[serde(skip)]
    pub code_hash: String,
    #[default]
    pub attempts: i16,
    pub expires_at: Timestamp,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
