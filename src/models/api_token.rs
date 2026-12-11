use laravel::model::{BelongsTo, model};
use laravel::str::Uuid;
use laravel::time::Timestamp;
use sha2::{Digest, Sha256};

use crate::models::User;

#[model]
pub struct ApiToken {
    pub id: u64,
    pub user_id: u64,
    pub name: String,
    #[serde(skip)]
    pub token_hash: String,
    pub last_used_at: Option<Timestamp>,
    /// The OAuth client the token was issued to, for a token an assistant got by signing in.
    pub oauth_client_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub user: BelongsTo<User>,
}

impl ApiToken {
    pub const PREFIX: &'static str = "lsrs_";

    pub fn hash(plain_text: &str) -> String {
        hex::encode(Sha256::digest(plain_text))
    }
}
