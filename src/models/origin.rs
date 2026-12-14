use laravel::model::model;
use laravel::time::Timestamp;

/// What made a learner's card or subskill: the Core version and commit that saved it, and the
/// model and client the assistant reported. Empty text means unknown.
#[model]
pub struct Origin {
    pub id: u64,
    pub user_id: u64,
    pub core_version: String,
    #[default]
    pub core_commit: String,
    #[default]
    pub model: String,
    #[default]
    pub client: String,
    pub created_at: Option<Timestamp>,
}
