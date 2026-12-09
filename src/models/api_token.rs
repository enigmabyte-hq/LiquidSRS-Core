use laravel::model::{BelongsTo, create, model};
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
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub user: BelongsTo<User>,
}

impl ApiToken {
    pub const PREFIX: &'static str = "lsrs_";

    /// Create a token for the user. Only its hash is stored, so the plain text is returned once.
    pub async fn issue(user: &User, name: &str) -> laravel::Result<(Self, String)> {
        let plain_text = format!("{}{}", Self::PREFIX, laravel::str::random(48));
        let token = create!(ApiToken {
            user,
            name,
            token_hash: Self::hash(&plain_text)
        })
        .await?;

        Ok((token, plain_text))
    }

    pub fn hash(plain_text: &str) -> String {
        hex::encode(Sha256::digest(plain_text))
    }
}
