use laravel::db::Json;
use laravel::model::{BelongsTo, HasMany, model};
use laravel::prelude::*;
use laravel::time::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::models::{Deck, User};

pub const MASTERY_LEVEL: u8 = 4;

/// A subskill as the tutor reports it, and as `skill_maps.subskills` keeps it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SubskillEntry {
    pub name: String,
    /// Adds this subskill to a topic that already has a map. Without it, a name the map doesn't
    /// have is refused, so a misspelled name isn't saved as a new subskill.
    #[serde(default, skip_serializing)]
    pub new: bool,
    /// From 0 (not started) to 5.
    pub level: u8,
    /// Misconceptions and what has been covered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// A general name for what this subskill teaches, shared across topics, such as "closures"
    /// for both "Closures in PHP" and "Closures in Rust". Reuse names from `concepts`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concept: Option<String>,
    /// Every general idea this subskill builds on, when it is more than one, the main one first.
    /// Replaces the saved list, and `concept` is then the first of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concepts: Option<Vec<String>>,
    /// How this level was found. `session` by default.
    #[serde(default, skip_serializing)]
    pub source: Option<LevelSource>,
    /// The subskill on this topic this one is a part of. An empty name moves it back to the top.
    /// Where it is now when left out. A subskill with parts takes its level from them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Subskills on this topic to learn before this one. Replaces the saved list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires: Option<Vec<String>>,
    /// Subskills of the learner's other topics to learn before this one. Replaces the saved list.
    #[serde(default, skip_serializing)]
    pub requires_elsewhere: Option<Vec<Elsewhere>>,
    /// What the learner answered on this subskill since the last save, oldest first. Kept only
    /// for a learner who chose to keep answers.
    #[serde(default, skip_serializing)]
    pub answers: Vec<AnswerEntry>,
}

/// A subskill of another topic, by the two names.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Elsewhere {
    pub topic: String,
    pub subskill: String,
}

/// One question of a session and what the learner answered.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
pub struct AnswerEntry {
    /// The question as it was asked.
    pub question: String,
    /// What the learner answered, in their words.
    #[serde(default)]
    pub answer: String,
    pub result: AnswerResult,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AnswerResult {
    Right,
    Partly,
    Wrong,
}

impl SubskillEntry {
    pub fn is_mastered(&self) -> bool {
        self.level >= MASTERY_LEVEL
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Enum, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LevelSource {
    /// The diagnostic placement at the start of a topic.
    Diagnostic,
    /// Teaching and questions in a session.
    #[default]
    Session,
    /// A spaced review of the topic, or a flashcard answer.
    Review,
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
    pub subskills: Json<Vec<SubskillEntry>>,
    #[default]
    pub areas: Json<Vec<String>>,
    pub notes: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub user: BelongsTo<User>,
    #[belongs_to]
    pub deck: BelongsTo<Option<Deck>>,
}

/// A learner-wide idea that subskills in different topics teach.
#[model]
pub struct Concept {
    pub id: u64,
    pub user_id: u64,
    pub name: String,
    #[serde(skip)]
    pub key: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct Subskill {
    pub id: u64,
    pub user_id: u64,
    pub skill_map_id: u64,
    /// The subskill this one is a part of, on the same topic.
    pub parent_id: Option<u64>,
    /// The first of its concepts. All of them are its [`SubskillConcept`] rows.
    pub concept_id: Option<u64>,
    pub name: String,
    #[serde(skip)]
    pub key: String,
    #[default]
    pub level: i16,
    /// The level the latest diagnostic placed this subskill at.
    pub diagnosed_level: Option<i16>,
    pub notes: Option<String>,
    pub mastered_at: Option<Timestamp>,
    /// The [`Origin`](crate::models::Origin) that added the subskill.
    #[serde(skip)]
    pub origin_id: Option<u64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub skill_map: BelongsTo<SkillMap>,
    #[belongs_to]
    pub concept: BelongsTo<Option<Concept>>,
    #[has_many]
    pub levels: HasMany<SubskillLevel>,
}

#[model]
pub struct SubskillLevel {
    pub id: u64,
    pub user_id: u64,
    pub subskill_id: u64,
    pub level: i16,
    #[default]
    pub source: LevelSource,
    pub created_at: Timestamp,
}

/// A concept a subskill teaches. A subskill may teach several.
#[model]
pub struct SubskillConcept {
    pub id: u64,
    pub user_id: u64,
    pub subskill_id: u64,
    pub concept_id: u64,
    pub created_at: Timestamp,
}

/// A subskill to learn before another one, in the same topic or another of the learner's.
#[model]
pub struct SubskillPrerequisite {
    pub id: u64,
    pub user_id: u64,
    /// The topic of the subskill that needs the other.
    pub skill_map_id: u64,
    pub subskill_id: u64,
    pub required_id: u64,
    pub created_at: Timestamp,
}

/// A question a learner answered in a session, kept with its subskill.
#[model]
pub struct SubskillAnswer {
    pub id: u64,
    pub user_id: u64,
    pub skill_map_id: u64,
    pub subskill_id: u64,
    pub question: String,
    pub answer: String,
    pub result: AnswerResult,
    pub created_at: Timestamp,
}

/// What a learner chose when asked. A choice is empty until they answer.
#[model]
pub struct LearnerChoice {
    pub id: u64,
    pub user_id: u64,
    pub keeps_answers: Option<bool>,
    /// The IANA name of the time zone the learner's study days are counted in.
    pub time_zone: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Matches names the way the tutor always has: trimmed, ignoring ASCII case.
pub fn name_key(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}
