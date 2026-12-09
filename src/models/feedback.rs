use laravel::model::{BelongsTo, model};
use laravel::time::Timestamp;

use crate::models::User;

#[model(table = "feedback")]
pub struct Feedback {
    pub id: u64,
    pub user_id: u64,
    pub message: String,
    pub context: Option<serde_json::Value>,
    pub shared: Option<bool>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub user: BelongsTo<User>,
}
