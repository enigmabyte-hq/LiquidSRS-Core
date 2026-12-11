use laravel::crypt::Encrypted;
use laravel::model::model;
use laravel::str::Uuid;
use laravel::time::Timestamp;

/// A deck or card the learner deleted, kept so the delete reaches the servers they sync with.
#[model(table = "deleted_records")]
pub struct DeletedRecord {
    pub id: u64,
    pub user_id: u64,
    pub uid: Uuid,
    pub deleted_at: Timestamp,
}

/// The server a learner syncs with, and the token that signs them in there.
#[model(table = "sync_links")]
pub struct SyncLink {
    pub id: u64,
    pub user_id: u64,
    pub url: String,
    #[serde(skip)]
    pub token: Encrypted<String>,
    pub last_synced_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
