use laravel::db::Json;
use laravel::model::{BelongsTo, model};
use laravel::time::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::models::{Deck, User};

pub const MASTERY_LEVEL: u8 = 4;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Subskill {
    pub name: String,
    /// From 0 (not started) to 5.
    pub level: u8,
    /// Misconceptions and what has been covered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

impl Subskill {
    pub fn is_mastered(&self) -> bool {
        self.level >= MASTERY_LEVEL
    }
}

#[model]
pub struct SkillMap {
    pub id: u64,
    pub user_id: u64,
    pub deck_id: Option<u64>,
    pub topic: String,
    #[default]
    pub target_level: i16,
    #[default]
    pub subskills: Json<Vec<Subskill>>,
    pub notes: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub user: BelongsTo<User>,
    #[belongs_to]
    pub deck: BelongsTo<Option<Deck>>,
}
