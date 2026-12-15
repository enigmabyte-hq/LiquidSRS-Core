use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use laravel::db::{self, Json};
use laravel::model::{create, update};
use laravel::time::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::actions::cards::{self, CheckedNotes, NewCard};
use crate::actions::origins::{self, Maker};
use crate::actions::refusals::{Limit, over, refuse};
use crate::actions::{decks, reviews};
use crate::models::{
    Card, CardSource, CardState, Concept, Deck, LevelSource, MASTERY_LEVEL, SkillMap, Subskill, SubskillEntry,
    SubskillLevel, SubskillPrerequisite, User, name_key,
};
use crate::support::names::{Name, NameError};
use crate::support::scheduling::Grade;
use crate::support::{counts, limits, storage};

mod answers;
mod edits;
mod links;
mod tree;

pub use answers::{
    AnswerKeeping, AnswerSummary, AnswerView, choose as choose_answer_keeping, keeping as answer_keeping,
};
pub use edits::{
    Moved, SubskillEdit, delete, delete_subskill, edit_subskill, move_subskill, move_topic, rename, rename_subskill,
};
pub use links::RequiredElsewhere;
use tree::{DEEPEST, Problem, Shape};

const HIGHEST_LEVEL: u8 = 5;
pub const MOST_SKILL_MAPS: u64 = 1_000;
pub const MOST_SUBSKILLS: usize = 200;
pub const MOST_AREAS: usize = 10;
const HISTORY_SHOWN: i64 = 30;
/// How many of a subskill's level changes are kept. Older ones are dropped.
pub const MOST_LEVEL_CHANGES_KEPT: usize = 200;
pub const MOST_CONCEPTS: u64 = 1_000;
/// How many topics the list returns in full, the latest first. Every topic is in its summaries.
pub const SKILL_MAPS_LISTED: usize = 20;
pub const RELATED_TOPICS_SHOWN: usize = 20;
/// How many other places a concept is known are shown for a subskill, the highest levels first.
pub const KNOWN_ELSEWHERE_SHOWN: usize = 3;
const CONCEPTS_SHOWN: i64 = 300;
/// How many of a learner's topics are named beside one that has no map yet, the latest first.
const OTHER_TOPICS_NAMED: usize = 50;
const SIMILAR_TOPICS_NAMED: usize = 5;
const STRONGEST_SHOWN: usize = 10;
const MOST_CREDITED_PER_SAVE: usize = 1_000;
const MOST_REQUIRED: usize = 10;
pub const MOST_CONCEPTS_PER_SUBSKILL: usize = 5;

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct TutorCard {
    #[serde(flatten)]
    pub card: NewCard,
    /// The subskill this card practises, by name. It must be on this topic's map.
    #[serde(default)]
    pub subskill: Option<String>,
    /// How hard the card is within its subskill, from 1 (the basics) to 5. Once the subskill's
    /// level reaches it, the card is credited instead of asked.
    #[serde(default)]
    pub level: Option<u8>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
pub struct Progress {
    /// The subskills whose levels this saves.
    #[serde(default)]
    pub subskills: Vec<SubskillEntry>,
    /// Session notes needed to resume later.
    #[serde(default)]
    pub notes: Option<String>,
    /// The level, from 1 to 5, at which a subskill counts as mastered. 4 by default.
    #[serde(default)]
    pub target_level: Option<u8>,
    /// Areas this topic belongs to, such as "Programming" or "Math". A topic may be in several.
    /// Replaces the saved areas.
    #[serde(default)]
    pub areas: Option<Vec<String>>,
    /// Cards on this topic's subskills: the main points of an overview the learner asked for,
    /// ideas they settled in the session, and subskills that just reached mastery.
    #[serde(default)]
    pub cards: Vec<TutorCard>,
    /// The learner's choice, once they have been asked, of whether their answers are kept with
    /// their subskills. It holds for every topic. `false` also removes the answers kept so far.
    #[serde(default)]
    pub keep_answers: Option<bool>,
}

/// A topic and its progress that passed [`checked`]. Only `checked` makes one, and [`save`]
/// takes nothing else:
///
/// ```compile_fail
/// use app::actions::tutor::{CheckedProgress, Progress};
///
/// let unchecked = CheckedProgress { progress: Progress::default() };
/// ```
#[derive(Clone, Debug)]
pub struct CheckedProgress {
    topic: Name,
    progress: Progress,
    notes: CheckedNotes,
    maker: Maker,
}

impl CheckedProgress {
    pub fn topic(&self) -> &Name {
        &self.topic
    }

    /// Stamps what the save adds with what `maker` reported.
    pub(crate) fn made_by(self, maker: Maker) -> Self {
        Self { maker, ..self }
    }
}

/// The topic and progress, once nothing in them is too long, too many or unnamed, whichever
/// surface they came from.
pub fn checked(topic: &str, progress: Progress) -> Result<CheckedProgress, String> {
    let too_long_name = |name: &str| name.trim().chars().count() > Name::LONGEST;
    let too_long_notes = |notes: &Option<String>| {
        notes
            .as_ref()
            .is_some_and(|notes| notes.chars().count() > cards::LONGEST_TEXT)
    };
    let areas = progress.areas.as_deref().unwrap_or_default();

    let topic = match Name::new(topic) {
        Ok(topic) => Some(topic),
        Err(NameError::Empty) => return Err("Name the topic.".to_owned()),
        Err(NameError::TooLong) => None,
    };
    let too_long = areas.iter().any(|area| too_long_name(area))
        || too_long_notes(&progress.notes)
        || progress.subskills.iter().any(|subskill| {
            too_long_name(&subskill.name)
                || subskill.concept.as_deref().is_some_and(too_long_name)
                || subskill.concepts.iter().flatten().any(|name| too_long_name(name))
                || subskill.parent.as_deref().is_some_and(too_long_name)
                || subskill.requires.iter().flatten().any(|name| too_long_name(name))
                || subskill
                    .requires_elsewhere
                    .iter()
                    .flatten()
                    .any(|other| too_long_name(&other.topic) || too_long_name(&other.subskill))
                || too_long_notes(&subskill.notes)
        });

    let Some(topic) = topic.filter(|_| !too_long) else {
        return Err(format!(
            "Topics, areas, subskill and concept names may be up to {} characters, and notes up to {} characters.",
            Name::LONGEST,
            cards::LONGEST_TEXT
        ));
    };
    if areas.len() > MOST_AREAS {
        return Err(format!("A topic may be in up to {MOST_AREAS} areas."));
    }
    if progress
        .subskills
        .iter()
        .any(|subskill| subskill.name.trim().is_empty())
    {
        return Err("Every subskill needs a name.".to_owned());
    }
    if progress.subskills.iter().any(|subskill| {
        subskill
            .requires
            .as_ref()
            .is_some_and(|names| names.len() > MOST_REQUIRED)
            || subskill
                .requires_elsewhere
                .as_ref()
                .is_some_and(|others| others.len() > MOST_REQUIRED)
    }) {
        return Err(format!(
            "A subskill may need up to {MOST_REQUIRED} others of its topic first, and {MOST_REQUIRED} of other topics."
        ));
    }
    if progress
        .subskills
        .iter()
        .flat_map(|subskill| subskill.requires_elsewhere.iter().flatten())
        .any(|other| other.topic.trim().is_empty() || other.subskill.trim().is_empty())
    {
        return Err("Each of `requires_elsewhere` names a `topic` and a `subskill` in it.".to_owned());
    }
    if progress.subskills.iter().any(|subskill| {
        subskill
            .concepts
            .as_ref()
            .is_some_and(|names| names.len() > MOST_CONCEPTS_PER_SUBSKILL)
    }) {
        return Err(format!(
            "A subskill may have up to {MOST_CONCEPTS_PER_SUBSKILL} concepts."
        ));
    }
    if let Some(problem) = answers::problem(&progress.subskills) {
        return Err(problem);
    }

    let notes = cards::checked(progress.cards.iter().map(|card| card.card.clone()).collect())?;

    Ok(CheckedProgress {
        topic,
        progress,
        notes,
        maker: Maker::default(),
    })
}

#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct Saved {
    pub skill_map: SkillMap,
    pub cards_created: usize,
    /// Subskills that reached the mastery level in this update and now belong in the SRS deck.
    pub newly_mastered: Vec<String>,
    pub complete: bool,
    /// Existing cards at or below a subskill's new level that were new or due, now reviewed as
    /// known instead of asked.
    pub cards_credited: usize,
    /// How many of the answers sent were kept. None are unless the learner chose to keep them.
    pub answers_saved: usize,
    /// The subskills this save added, moved, or kept cards or answers on, in map order.
    pub changed: Vec<Change>,
    #[serde(flatten)]
    pub overview: Overview,
}

impl Saved {
    /// The save without the map: what it changed, where the topic stands, and what comes next.
    pub fn brief(&self) -> SavedBrief {
        let rated: Vec<&SubskillView> = self
            .overview
            .subskills
            .iter()
            .filter(|subskill| !subskill.has_parts)
            .collect();
        let target = self.skill_map.target_level;

        SavedBrief {
            skill_map: TopicBrief::of(&self.skill_map),
            subskills_rated: rated.len(),
            at_target: rated.iter().filter(|subskill| subskill.level >= target).count(),
            overall_progress: self.overview.overall_progress,
            next: self.overview.next,
            next_subskill: self.overview.next_subskill.clone(),
            cards_created: self.cards_created,
            newly_mastered: self.newly_mastered.clone(),
            complete: self.complete,
            cards_credited: self.cards_credited,
            answers_saved: self.answers_saved,
            changed: self.changed.clone(),
            keep_answers: self.overview.keep_answers,
        }
    }
}

/// What a save changed and where its topic stands, without the map.
#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct SavedBrief {
    pub skill_map: TopicBrief,
    /// Subskills without parts, which hold the levels.
    pub subskills_rated: usize,
    pub at_target: usize,
    /// How far those subskills are toward the target level, from 0 to 1.
    pub overall_progress: f64,
    /// The subskill to work on next, by id and by name.
    pub next: Option<u64>,
    pub next_subskill: Option<String>,
    pub cards_created: usize,
    pub newly_mastered: Vec<String>,
    pub complete: bool,
    pub cards_credited: usize,
    pub answers_saved: usize,
    pub changed: Vec<Change>,
    pub keep_answers: AnswerKeeping,
}

#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct TopicBrief {
    pub id: u64,
    pub topic: String,
    pub target_level: i16,
    pub areas: Vec<String>,
}

impl TopicBrief {
    pub fn of(skill_map: &SkillMap) -> Self {
        Self {
            id: skill_map.id,
            topic: skill_map.topic.clone(),
            target_level: skill_map.target_level,
            areas: skill_map.areas.0.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct Change {
    pub id: u64,
    pub name: String,
    /// The subskill this one is a part of.
    pub parent_id: Option<u64>,
    /// Whether it has parts, and so shows their `progress` instead of a level of its own.
    pub has_parts: bool,
    pub progress: f64,
    /// The level before this save, or none for a subskill it added.
    pub from: Option<i16>,
    pub level: i16,
    pub cards_created: usize,
    pub answers_saved: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
#[non_exhaustive]
pub struct Overview {
    /// Every subskill, each one before its parts.
    pub subskills: Vec<SubskillView>,
    pub related: Related,
    /// The subskill to work on next: the lowest part below the target whose prerequisites are
    /// at the target.
    pub next: Option<u64>,
    /// The name of `next`.
    pub next_subskill: Option<String>,
    /// How far the whole topic is toward the target level, from 0 to 1: the mean over subskills
    /// without parts.
    pub overall_progress: f64,
    /// `ask` until the learner has said whether their answers are kept.
    pub keep_answers: AnswerKeeping,
}

#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct SubskillView {
    pub id: u64,
    pub name: String,
    /// The subskill this one is a part of.
    pub parent_id: Option<u64>,
    /// 1 at the top of the topic.
    pub depth: u8,
    /// Whether this subskill has parts, and so takes its level from them.
    pub has_parts: bool,
    /// Subskills of this topic to learn before this one.
    pub requires: Vec<u64>,
    /// Subskills of the learner's other topics to learn before this one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub requires_elsewhere: Vec<RequiredElsewhere>,
    /// How far its parts are toward the target level, from 0 to 1.
    pub progress: f64,
    pub level: i16,
    /// Where the latest diagnostic placed it.
    pub diagnosed_level: Option<i16>,
    /// The first of its concepts.
    pub concept: Option<String>,
    /// Every general idea it builds on, when it is more than one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub concepts: Vec<String>,
    pub notes: Option<String>,
    pub mastered_at: Option<Timestamp>,
    /// Level changes, oldest first.
    pub history: Vec<LevelChange>,
    /// For a subskill with parts, these count its parts' cards too.
    pub cards: CardStats,
    /// The same concept in the learner's other topics.
    pub known_elsewhere: Vec<KnownElsewhere>,
    /// What the learner answered here, when they keep answers.
    pub answers: AnswerSummary,
}

impl SubskillView {
    /// The subskill's place in the map and its level, without its history, cards or answers.
    pub fn outline(&self) -> SubskillOutline {
        SubskillOutline {
            id: self.id,
            name: self.name.clone(),
            parent_id: self.parent_id,
            depth: self.depth,
            has_parts: self.has_parts,
            level: self.level,
            requires: self.requires.clone(),
            requires_elsewhere: self.requires_elsewhere.clone(),
        }
    }
}

/// Where a subskill sits in its map, and its level.
#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct SubskillOutline {
    pub id: u64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<u64>,
    /// 1 at the top of the topic.
    pub depth: u8,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub has_parts: bool,
    pub level: i16,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub requires_elsewhere: Vec<RequiredElsewhere>,
}

#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct LevelChange {
    pub level: i16,
    pub source: LevelSource,
    pub at: Timestamp,
}

#[derive(Clone, Debug, Default, Serialize)]
#[non_exhaustive]
pub struct CardStats {
    pub total: i64,
    pub new: i64,
    pub due: i64,
    pub lapses: i64,
    /// Share of the learner's own reviews of these cards that weren't Again.
    pub retention: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct KnownElsewhere {
    pub concept: String,
    pub topic: String,
    pub subskill: String,
    pub level: i16,
}

#[derive(Clone, Debug, Default, Serialize)]
#[non_exhaustive]
pub struct Related {
    /// The learner's other topics that share an area with this one.
    pub topics: Vec<TopicSummary>,
    /// Concepts the learner has, with their highest level and the topics that teach them. Reuse
    /// these names so knowledge links across topics.
    pub concepts: Vec<ConceptSummary>,
}

#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct TopicSummary {
    pub topic: String,
    pub areas: Vec<String>,
    /// Subskills without parts, which hold the levels.
    pub subskills: usize,
    pub mastered: usize,
    pub target_level: i16,
    pub complete: bool,
    pub updated_at: Timestamp,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub strongest: Vec<Strongest>,
}

#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct Strongest {
    pub name: String,
    pub level: i16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub concept: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct ConceptSummary {
    pub name: String,
    pub level: i64,
    /// Whether any subskill with this concept was placed by a diagnostic or raised above zero.
    /// An untested concept still links topics, but its level says nothing about the learner.
    pub tested: bool,
    pub topics: Vec<String>,
}

/// The topics a learner already has, read against a topic that has no map yet so the same
/// subject isn't started twice.
pub(crate) struct OtherTopics {
    /// Topics named like the one asked for: the same words in other letter case or order, or
    /// every word of the shorter name in the longer, as "C++" is in "C++ pointers".
    pub similar: Vec<String>,
    /// The learner's topics by name, the latest first, up to a number.
    pub names: Vec<String>,
}

#[derive(db::FromRow)]
struct TopicName {
    topic: String,
}

pub(crate) async fn other_topics(user: &User, topic: &str) -> laravel::Result<OtherTopics> {
    let user_id = user.id;
    let names: Vec<String> =
        db::query!("SELECT topic FROM skill_maps WHERE user_id = {user_id} ORDER BY updated_at DESC, id DESC")
            .select_as::<TopicName>()
            .await?
            .into_iter()
            .map(|row| row.topic)
            .collect();
    let asked = words(topic);
    let similar = names
        .iter()
        .filter(|name| resembles(&asked, &words(name)))
        .take(SIMILAR_TOPICS_NAMED)
        .cloned()
        .collect();

    Ok(OtherTopics {
        similar,
        names: names.into_iter().take(OTHER_TOPICS_NAMED).collect(),
    })
}

/// A name's words in lower case. `+` and `#` stay in a word, so "C++" and "C#" aren't "C".
fn words(name: &str) -> HashSet<String> {
    name.split(|letter: char| !(letter.is_alphanumeric() || letter == '+' || letter == '#'))
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn resembles(asked: &HashSet<String>, saved: &HashSet<String>) -> bool {
    !asked.is_empty() && !saved.is_empty() && (asked.is_subset(saved) || saved.is_subset(asked))
}

pub async fn find(user: &User, topic: &str) -> laravel::Result<Option<SkillMap>> {
    SkillMap::first_where(SkillMap::user_id.eq(user.id) & SkillMap::topic.eq(topic.trim())).await
}

/// Every topic in brief, the latest first, counted from the subskill rows without reading any
/// topic's notes.
pub async fn topics(user: &User) -> laravel::Result<Vec<TopicSummary>> {
    Ok(summaries(user).await?.into_iter().map(|(_, summary)| summary).collect())
}

/// The learner's latest topics in full.
pub async fn latest(user: &User) -> laravel::Result<Vec<SkillMap>> {
    SkillMap::query()
        .filter(SkillMap::user_id.eq(user.id))
        .order_by(SkillMap::updated_at.desc())
        .order_by(SkillMap::id.desc())
        .limit(SKILL_MAPS_LISTED as u64)
        .get()
        .await
}

#[derive(db::FromRow)]
struct SummaryRow {
    id: i64,
    topic: String,
    areas: String,
    target_level: i16,
    updated_at: Timestamp,
    subskills: i64,
    mastered: i64,
    at_target: i64,
}

async fn summaries(user: &User) -> laravel::Result<Vec<(u64, TopicSummary)>> {
    let user_id = user.id;
    let mastery = i16::from(MASTERY_LEVEL);
    let rows = db::query!(
        "SELECT skill_maps.id AS id, skill_maps.topic AS topic, skill_maps.areas::text AS areas,
                skill_maps.target_level AS target_level, skill_maps.updated_at AS updated_at,
                COUNT(subskills.id) AS subskills,
                COUNT(subskills.id) FILTER (WHERE subskills.level >= {mastery}) AS mastered,
                COUNT(subskills.id) FILTER (WHERE subskills.level >= skill_maps.target_level) AS at_target
         FROM skill_maps
         LEFT JOIN subskills ON subskills.skill_map_id = skill_maps.id
              AND NOT EXISTS (SELECT 1 FROM subskills AS part WHERE part.parent_id = subskills.id)
         WHERE skill_maps.user_id = {user_id}
         GROUP BY skill_maps.id
         ORDER BY skill_maps.updated_at DESC, skill_maps.id DESC"
    )
    .select_as::<SummaryRow>()
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| {
            let summary = TopicSummary {
                topic: row.topic,
                areas: serde_json::from_str(&row.areas).unwrap_or_default(),
                subskills: usize::try_from(row.subskills).unwrap_or_default(),
                mastered: usize::try_from(row.mastered).unwrap_or_default(),
                target_level: row.target_level,
                complete: row.subskills > 0 && row.at_target == row.subskills,
                updated_at: row.updated_at,
                strongest: Vec::new(),
            };

            (row.id.unsigned_abs(), summary)
        })
        .collect())
}

/// Saves the progress, or nothing at all when it would take the learner past a limit.
pub async fn save(user: &User, checked: CheckedProgress) -> laravel::Result<Saved> {
    db::transaction(async |_| {
        // Saves take turns, so two at once can't both find a topic missing or both count the
        // learner's topics and notes before either writes.
        counts::hold(user.id).await?;

        let saved = write(user, checked).await?;

        check_room(user).await?;

        Ok(saved)
    })
    .await
}

/// What the learner's topics hold is counted once the save is written, because notes that were
/// sent replace the ones kept and notes that were left out stay.
async fn check_room(user: &User) -> laravel::Result<()> {
    storage::check_room(user.id).await?;

    let Some(most) = limits::of(user.id).await?.most_tutor_bytes_per_learner else {
        return Ok(());
    };
    let kept = bytes_kept(user.id).await?;

    if kept > most.get() {
        return Err(over(
            Limit::TutorBytes,
            format!(
                "This account's tutoring topics may hold up to {most} bytes of notes, subskill names and kept answers, \
and with these they would hold {kept}. Shorten the notes, or send fewer answers."
            ),
        ));
    }

    Ok(())
}

async fn bytes_kept(user_id: u64) -> laravel::Result<u64> {
    let bytes = db::query!(
        "SELECT (COALESCE((SELECT SUM(octet_length(notes)) FROM skill_maps WHERE user_id = {user_id}), 0)
               + COALESCE((SELECT SUM(octet_length(name) + COALESCE(octet_length(notes), 0))
                           FROM subskills WHERE user_id = {user_id}), 0)
               + COALESCE((SELECT SUM(octet_length(question) + octet_length(answer))
                           FROM subskill_answers WHERE user_id = {user_id}), 0))::int8"
    )
    .scalar::<i64>()
    .await?;

    Ok(bytes.unwrap_or(0).unsigned_abs())
}

async fn write(user: &User, checked: CheckedProgress) -> laravel::Result<Saved> {
    let CheckedProgress {
        topic,
        progress,
        notes: card_notes,
        maker,
    } = checked;
    let existing = find(user, topic.as_str()).await?;

    if existing.is_none() && SkillMap::query().filter(SkillMap::user_id.eq(user.id)).count().await? >= MOST_SKILL_MAPS {
        return Err(over(
            Limit::Topics,
            format!("A learner may have up to {MOST_SKILL_MAPS} tutoring topics. Continue an existing one."),
        ));
    }

    if let Some(skill_map) = &existing {
        check_known(skill_map, &progress.subskills).await?;
    }

    let mut entries = existing
        .as_ref()
        .map(|skill_map| skill_map.subskills.0.clone())
        .unwrap_or_default();
    let mut reported_entries = Vec::new();

    for mut reported in progress.subskills {
        reported.name = reported.name.trim().to_owned();
        reported.level = reported.level.min(HIGHEST_LEVEL);
        reported.concept = reported
            .concept
            .map(|concept| concept.trim().to_owned())
            .filter(|concept| !concept.is_empty());
        reported.concepts = named_concepts(&reported);
        reported.parent = reported.parent.map(|parent| parent.trim().to_owned());
        reported.requires = reported.requires.map(|names| distinct_names(&names));

        match entries
            .iter_mut()
            .find(|known| known.name.eq_ignore_ascii_case(&reported.name))
        {
            Some(known) => {
                known.level = reported.level;
                known.notes = reported.notes.clone().or(known.notes.take());
                if let Some(concepts) = &reported.concepts {
                    known.concept = concepts.first().cloned();
                    known.concepts = Some(concepts.clone()).filter(|concepts| concepts.len() > 1);
                }
                known.parent = reported.parent.clone().or(known.parent.take());
                known.requires = reported.requires.clone().or(known.requires.take());
            }
            None => entries.push(SubskillEntry {
                concept: reported
                    .concepts
                    .as_ref()
                    .and_then(|concepts| concepts.first().cloned()),
                concepts: reported.concepts.clone().filter(|concepts| concepts.len() > 1),
                ..reported.clone()
            }),
        }

        reported_entries.push(reported);
    }

    if entries.len() > MOST_SUBSKILLS {
        return Err(over(
            Limit::Subskills,
            format!("A topic may have up to {MOST_SUBSKILLS} subskills. Group related ones together."),
        ));
    }

    let on_map = |name: &str| entries.iter().any(|entry| name_key(&entry.name) == name_key(name));

    if let Some(name) = progress
        .cards
        .iter()
        .filter_map(|card| card.subskill.as_deref())
        .find(|name| !on_map(name))
    {
        return Err(refuse(format!(
            "A card names the subskill \"{name}\", which isn't on this topic's map. Send it in `subskills` too."
        )));
    }

    let mut skill_map = match existing {
        Some(skill_map) => skill_map,
        None => {
            SkillMap::first_or_create(
                SkillMap::user_id.eq(user.id) & SkillMap::topic.eq(topic.as_str()),
                create!(SkillMap { .. }),
            )
            .await?
        }
    };

    let target_level = progress
        .target_level
        .map_or(skill_map.target_level, |level| i16::from(level.min(HIGHEST_LEVEL)));
    let notes = progress.notes.or(skill_map.notes.clone());
    let areas = progress
        .areas
        .map_or_else(|| skill_map.areas.0.clone(), |areas| distinct_names(&areas));

    let before: HashMap<u64, i16> = Subskill::query()
        .filter(Subskill::skill_map_id.eq(skill_map.id))
        .get()
        .await?
        .into_iter()
        .map(|row| (row.id, row.level))
        .collect();
    let SavedRows {
        rows,
        raised,
        newly_mastered,
    } = save_subskills(user, &skill_map, &reported_entries, &maker).await?;
    links::check_order(user, skill_map.id).await?;

    for entry in &mut entries {
        if let Some(row) = rows.get(&name_key(&entry.name)) {
            entry.level = u8::try_from(row.level).unwrap_or_default();
        }
    }
    let complete = !rows.is_empty() && rows.values().all(|row| row.level >= target_level);

    update!(skill_map {
        subskills: Json(entries),
        target_level,
        notes,
        areas: Json(areas)
    })
    .await?;

    let mut cards_created = 0;
    let mut created = HashSet::new();
    let mut cards_on: HashMap<u64, usize> = HashMap::new();

    if !progress.cards.is_empty() {
        // A renamed topic, or its renamed deck, keeps the deck it has. The topic's own deck is the
        // learner's, by its foreign key.
        let linked = match skill_map.deck_id {
            Some(deck_id) => Deck::find(deck_id).await?,
            None => None,
        };
        let deck = match linked {
            Some(deck) => deck,
            None => decks::find_or_create(user, &Name::after("Tutor: ", &topic)).await?,
        };
        let links: Vec<_> = progress
            .cards
            .iter()
            .map(|card| {
                let subskill_id = card
                    .subskill
                    .as_deref()
                    .and_then(|name| rows.get(&name_key(name)))
                    .map(|row| row.id);
                let level = card.level.map(|level| i16::from(level.clamp(1, HIGHEST_LEVEL)));

                (subskill_id, level, cards::cards_made(&card.card))
            })
            .collect();
        let made = cards::create_by(&deck, card_notes, CardSource::Tutor, &maker).await?;
        let mut made_ids = made.iter().map(|card| card.id);

        for (subskill_id, level, count) in links {
            let ids: Vec<u64> = made_ids.by_ref().take(count).collect();

            created.extend(ids.iter().copied());
            if let Some(subskill_id) = subskill_id {
                let count = cards_on.entry(subskill_id).or_default();
                *count = count.saturating_add(ids.len());
            }

            if subskill_id.is_some() || level.is_some() {
                update!(Card::query().filter(Card::id.is_in(ids)) { subskill_id, level }).await?;
            }
        }

        cards_created = made.len();

        update!(skill_map { deck_id: deck.id }).await?;
    }

    let cards_credited = credit(user, &raised, &created).await?;
    let keeping = match progress.keep_answers {
        Some(keep) => answers::choose(user, keep).await?,
        None => answers::keeping(user).await?,
    };
    let answers_on = match keeping {
        AnswerKeeping::On => answers::keep(user, &skill_map, &rows, &reported_entries).await?,
        _ => HashMap::new(),
    };
    let overview = overview(user, &skill_map).await?;
    let changed = overview
        .subskills
        .iter()
        .filter_map(|subskill| {
            let change = Change {
                id: subskill.id,
                name: subskill.name.clone(),
                parent_id: subskill.parent_id,
                has_parts: subskill.has_parts,
                progress: subskill.progress,
                from: before.get(&subskill.id).copied(),
                level: subskill.level,
                cards_created: cards_on.get(&subskill.id).copied().unwrap_or_default(),
                answers_saved: answers_on.get(&subskill.id).copied().unwrap_or_default(),
            };
            let moved = change.from != Some(change.level);

            (moved || change.cards_created > 0 || change.answers_saved > 0).then_some(change)
        })
        .collect();

    Ok(Saved {
        skill_map,
        cards_created,
        newly_mastered,
        complete,
        cards_credited,
        answers_saved: answers_on.values().fold(0, |sum, &count| sum.saturating_add(count)),
        changed,
        overview,
    })
}

/// Refuses a subskill the topic's map doesn't have unless the save marks it `new`, naming the
/// map's subskills it is closest to.
async fn check_known(skill_map: &SkillMap, reported: &[SubskillEntry]) -> laravel::Result<()> {
    let names: Vec<String> = Subskill::query()
        .filter(Subskill::skill_map_id.eq(skill_map.id))
        .order_by(Subskill::id)
        .get()
        .await?
        .into_iter()
        .map(|row| row.name)
        .collect();
    let known = |key: &str| {
        names.iter().any(|name| name_key(name) == key)
            || reported.iter().any(|entry| entry.new && name_key(&entry.name) == key)
    };
    let Some(unknown) = reported.iter().find(|entry| !known(&name_key(&entry.name))) else {
        return Ok(());
    };

    let key = name_key(&unknown.name);
    let close: Vec<String> = names
        .iter()
        .filter(|name| {
            let other = name_key(name);
            key.contains(&other) || other.contains(&key)
        })
        .take(3)
        .map(|name| format!("\"{name}\""))
        .collect();
    let hint = match close.as_slice() {
        [] => String::new(),
        close => format!(" Did you mean {}?", close.join(" or ")),
    };

    Err(refuse(format!(
        "\"{}\" isn't a subskill of \"{}\".{hint} To add it to the map, send it with `new: true`.",
        unknown.name.trim(),
        skill_map.topic
    )))
}

struct SavedRows {
    /// The topic's rows by name key.
    rows: HashMap<String, Subskill>,
    /// Subskills whose easier cards are now known: those whose level rose, or that a diagnostic
    /// or review just placed.
    raised: Vec<(u64, i16)>,
    newly_mastered: Vec<String>,
}

/// Where each subskill sits once the reported parents and prerequisites are applied, or a
/// refusal when that shape can't be kept.
fn shape_after(
    rows: &HashMap<String, Subskill>,
    prerequisites: &[SubskillPrerequisite],
    reported: &[SubskillEntry],
) -> laravel::Result<Shape> {
    let mut shape = shape_of(rows.values(), prerequisites);

    for entry in reported {
        let Some(subskill) = rows.get(&name_key(&entry.name)).map(|row| row.id) else {
            continue;
        };
        let named = |name: &str, role: &str| {
            rows.get(&name_key(name)).map(|row| row.id).ok_or_else(|| {
                refuse(format!(
                    "\"{}\" names \"{}\" as {role}, which isn't on this topic's map. Send it in `subskills` too.",
                    entry.name,
                    name.trim()
                ))
            })
        };

        if let Some(parent) = &entry.parent {
            if parent.is_empty() {
                shape.parent.remove(&subskill);
            } else {
                shape.parent.insert(subskill, named(parent, "its parent")?);
            }
        }
        if let Some(required) = &entry.requires {
            let required = required
                .iter()
                .map(|name| named(name, "a prerequisite"))
                .collect::<laravel::Result<_>>()?;

            shape.requires.insert(subskill, required);
        }
    }

    check_shape(&shape, rows.values())?;

    Ok(shape)
}

/// Refuses a shape a topic can't take, naming the subskills from `rows`.
fn check_shape<'a>(shape: &Shape, rows: impl Iterator<Item = &'a Subskill> + Clone) -> laravel::Result<()> {
    let name = |id: u64| {
        rows.clone()
            .find(|row| row.id == id)
            .map_or("", |row| row.name.as_str())
    };

    match shape.problem() {
        None => Ok(()),
        Some(Problem::PartOfItself(subskill)) => Err(refuse(format!(
            "\"{}\" can't be a part of itself, even through its parts.",
            name(subskill)
        ))),
        Some(Problem::TooDeep(subskill)) => Err(refuse(format!(
            "\"{}\" would be more than {DEEPEST} levels deep. Subskills nest up to {DEEPEST} levels.",
            name(subskill)
        ))),
        Some(Problem::NeedsOwnBranch(subskill, other)) => Err(refuse(format!(
            "\"{}\" can't need \"{}\" first: one is a part of the other.",
            name(subskill),
            name(other)
        ))),
        Some(Problem::NeedsItself(subskill)) => Err(refuse(format!(
            "\"{}\" would need itself first, through its prerequisites.",
            name(subskill)
        ))),
    }
}

fn shape_of<'a>(rows: impl Iterator<Item = &'a Subskill>, prerequisites: &[SubskillPrerequisite]) -> Shape {
    let mut shape = Shape::default();

    for row in rows {
        shape.ids.push(row.id);
        if let Some(parent_id) = row.parent_id {
            shape.parent.insert(row.id, parent_id);
        }
    }
    shape.ids.sort_unstable();
    // A prerequisite in another topic isn't part of this shape.
    for prerequisite in prerequisites
        .iter()
        .filter(|prerequisite| shape.ids.binary_search(&prerequisite.required_id).is_ok())
    {
        shape
            .requires
            .entry(prerequisite.subskill_id)
            .or_default()
            .push(prerequisite.required_id);
    }

    shape
}

/// Writes the reported subskills: their parents and prerequisites, the levels and history of
/// those without parts, then the levels of those with parts.
async fn save_subskills(
    user: &User,
    skill_map: &SkillMap,
    reported: &[SubskillEntry],
    maker: &Maker,
) -> laravel::Result<SavedRows> {
    let mut rows: HashMap<String, Subskill> = Subskill::query()
        .filter(Subskill::skill_map_id.eq(skill_map.id))
        .get()
        .await?
        .into_iter()
        .map(|row| (row.key.clone(), row))
        .collect();
    let earlier: HashMap<u64, i16> = rows.values().map(|row| (row.id, row.level)).collect();
    let mut added = HashSet::new();
    let mut origin_id = None;

    for entry in reported {
        if let Entry::Vacant(slot) = rows.entry(name_key(&entry.name)) {
            let origin = match origin_id {
                Some(origin) => origin,
                None => *origin_id.insert(origins::stamp(user.id, maker).await?),
            };
            let row = create!(Subskill {
                user_id: user.id,
                skill_map_id: skill_map.id,
                name: entry.name.clone(),
                key: slot.key().clone(),
                origin_id: Some(origin),
            })
            .await?;

            added.insert(row.id);
            slot.insert(row);
        }
    }

    let prerequisites = SubskillPrerequisite::query()
        .filter(SubskillPrerequisite::skill_map_id.eq(skill_map.id))
        .order_by(SubskillPrerequisite::id)
        .get()
        .await?;
    let shape = shape_after(&rows, &prerequisites, reported)?;
    let parts = shape.parts();
    let mut raised = Vec::new();
    let mut newly_mastered = Vec::new();

    save_shape(user, skill_map, &shape, &mut rows, reported).await?;

    for entry in reported {
        let key = name_key(&entry.name);
        let Some(mut row) = rows.remove(&key) else {
            continue;
        };
        let is_new = added.remove(&row.id);
        let concept_id = match &entry.concepts {
            Some(names) => links::set_concepts(user, row.id, names).await?,
            None => row.concept_id,
        };
        let notes = entry.notes.clone().or(row.notes.clone());

        // A subskill with parts takes its level from them, below.
        if parts.contains_key(&row.id) {
            update!(row { notes, concept_id }).await?;
            rows.insert(key, row);
            continue;
        }

        let earlier = row.level;
        let level = i16::from(entry.level);
        let placed = matches!(entry.source, Some(LevelSource::Diagnostic | LevelSource::Review));
        let diagnosed_level = if entry.source == Some(LevelSource::Diagnostic) {
            Some(level)
        } else {
            row.diagnosed_level
        };
        let mastered_at = entry
            .is_mastered()
            .then(|| row.mastered_at.unwrap_or_else(|| laravel::now().timestamp()));

        update!(row {
            level,
            diagnosed_level,
            notes,
            concept_id,
            mastered_at
        })
        .await?;

        if !is_new && (level > earlier || placed) {
            raised.push((row.id, level));
        }
        if entry.is_mastered() && earlier < i16::from(MASTERY_LEVEL) {
            newly_mastered.push(row.name.clone());
        }

        if is_new || earlier != level || entry.source.is_some() {
            create!(SubskillLevel {
                user_id: user.id,
                subskill_id: row.id,
                level,
                source: entry.source.unwrap_or_default(),
                created_at: laravel::now().timestamp(),
            })
            .await?;

            drop_old_changes(row.id).await?;
        }

        rows.insert(key, row);
    }

    roll_up(&shape, &mut rows).await?;

    // A subskill with parts has its own cards known up to the lowest of its parts.
    let now: HashMap<u64, i16> = rows.values().map(|row| (row.id, row.level)).collect();
    let mut with_parts: Vec<&Subskill> = rows.values().filter(|row| parts.contains_key(&row.id)).collect();
    with_parts.sort_unstable_by_key(|row| row.id);

    for row in with_parts {
        let (before, after) = (shape.lowest(row.id, &earlier), shape.lowest(row.id, &now));

        if after > before {
            raised.push((row.id, after));
            if after >= i16::from(MASTERY_LEVEL) && before < i16::from(MASTERY_LEVEL) {
                newly_mastered.push(row.name.clone());
            }
        }
    }

    Ok(SavedRows {
        rows,
        raised,
        newly_mastered,
    })
}

/// Writes the parents and prerequisites the save sent.
async fn save_shape(
    user: &User,
    skill_map: &SkillMap,
    shape: &Shape,
    rows: &mut HashMap<String, Subskill>,
    reported: &[SubskillEntry],
) -> laravel::Result<()> {
    for entry in reported {
        let key = name_key(&entry.name);
        let Some(mut row) = rows.remove(&key) else {
            continue;
        };
        let parent_id = shape.parent.get(&row.id).copied();

        // An entry that names no parent leaves the shape, and so this, as it was.
        if row.parent_id != parent_id {
            update!(row { parent_id }).await?;
        }

        if entry.requires.is_some() {
            let required = shape.requires.get(&row.id).cloned().unwrap_or_default();

            links::replace_required(user, &row, &required, false).await?;
        }
        if let Some(others) = &entry.requires_elsewhere {
            let required = links::elsewhere(user, skill_map, &entry.name, others).await?;

            links::replace_required(user, &row, &required, true).await?;
        }

        rows.insert(key, row);
    }

    Ok(())
}

/// Gives each subskill with parts the level its parts add up to.
async fn roll_up(shape: &Shape, rows: &mut HashMap<String, Subskill>) -> laravel::Result<()> {
    let levels: HashMap<u64, i16> = rows.values().map(|row| (row.id, row.level)).collect();
    let rolled = shape.rolled_up(&levels, i16::from(MASTERY_LEVEL));

    for row in rows.values_mut() {
        let Some(&level) = rolled.get(&row.id) else {
            continue;
        };
        if level == row.level {
            continue;
        }
        let mastered_at =
            (level >= i16::from(MASTERY_LEVEL)).then(|| row.mastered_at.unwrap_or_else(|| laravel::now().timestamp()));

        update!(row { level, mastered_at }).await?;
    }

    Ok(())
}

async fn drop_old_changes(subskill_id: u64) -> laravel::Result<()> {
    let kept = MOST_LEVEL_CHANGES_KEPT as u64;

    db::query!(
        "DELETE FROM subskill_levels
         WHERE subskill_id = {subskill_id}
           AND id <= (SELECT id FROM subskill_levels WHERE subskill_id = {subskill_id}
                      ORDER BY id DESC OFFSET {kept} LIMIT 1)"
    )
    .delete()
    .await?;

    Ok(())
}

async fn concept(user: &User, name: &str) -> laravel::Result<Concept> {
    let key = name_key(name);

    if let Some(concept) = Concept::first_where(Concept::user_id.eq(user.id) & Concept::key.eq(key.as_str())).await? {
        return Ok(concept);
    }

    counts::hold(user.id).await?;

    let kept = Concept::query().filter(Concept::user_id.eq(user.id)).count().await?;

    if kept >= MOST_CONCEPTS {
        return Err(over(
            Limit::Concepts,
            format!("A learner may have up to {MOST_CONCEPTS} concepts. Reuse a name from `concepts`."),
        ));
    }

    Concept::first_or_create(
        Concept::user_id.eq(user.id) & Concept::key.eq(key.as_str()),
        create!(Concept {
            user_id: user.id,
            name: name.to_owned(),
            key: key.clone(),
        }),
    )
    .await
}

/// Reviews as known the new or due cards whose level a subskill has now reached, skipping cards
/// made in the same save, up to a number per save.
async fn credit(user: &User, raised: &[(u64, i16)], created: &HashSet<u64>) -> laravel::Result<usize> {
    let mut credited = 0usize;

    for &(subskill_id, level) in raised {
        let left = MOST_CREDITED_PER_SAVE.saturating_sub(credited);
        if left == 0 {
            break;
        }

        let at_or_below = Card::query()
            .filter(Card::subskill_id.eq(subskill_id) & Card::level.le(level))
            .select_column(Card::id);
        let states = CardState::query()
            .filter(CardState::user_id.eq(user.id) & CardState::card_id.is_in(at_or_below))
            .filter(CardState::reps.eq(0) | CardState::due_at.le(laravel::now()))
            .order_by(CardState::card_id)
            .limit(left.saturating_add(created.len()) as u64)
            .get()
            .await?;

        for state in states
            .iter()
            .filter(|state| !created.contains(&state.card_id))
            .take(left)
        {
            if reviews::record(user, state.card_id, Grade::Easy, CardSource::Tutor)
                .await?
                .is_some()
            {
                credited = credited.saturating_add(1);
            }
        }
    }

    Ok(credited)
}

pub async fn overview(user: &User, skill_map: &SkillMap) -> laravel::Result<Overview> {
    let rows = Subskill::query()
        .filter(Subskill::skill_map_id.eq(skill_map.id))
        .get()
        .await?;
    let prerequisites = SubskillPrerequisite::query()
        .filter(SubskillPrerequisite::skill_map_id.eq(skill_map.id))
        .order_by(SubskillPrerequisite::id)
        .get()
        .await?;
    let shape = shape_of(rows.iter(), &prerequisites);
    let position = |row: &Subskill| {
        skill_map
            .subskills
            .0
            .iter()
            .position(|entry| name_key(&entry.name) == row.key)
            .unwrap_or(usize::MAX)
    };
    let positions: HashMap<u64, usize> = rows.iter().map(|row| (row.id, position(row))).collect();
    let order = shape.in_order(|id| (positions.get(&id).copied().unwrap_or(usize::MAX), id));
    let parts = shape.parts();
    let levels: HashMap<u64, i16> = rows.iter().map(|row| (row.id, row.level)).collect();
    // Read from the parts each time, so a subskill with parts is right before its row is next saved.
    let rolled = shape.rolled_up(&levels, i16::from(MASTERY_LEVEL));
    let target = skill_map.target_level.max(1);
    let mut elsewhere_required = links::required_elsewhere(skill_map.id).await?;
    let held_back: HashSet<u64> = elsewhere_required
        .iter()
        .filter(|(_, required)| required.iter().any(|other| !other.ready))
        .map(|(subskill, _)| *subskill)
        .collect();
    let next = shape.next(&levels, skill_map.target_level, &order, &held_back);

    let mut history: HashMap<u64, Vec<LevelChange>> = HashMap::new();
    let mut tallies = HashMap::new();
    let mut elsewhere: HashMap<u64, Vec<KnownElsewhere>> = HashMap::new();
    let mut concepts = HashMap::new();
    let keep_answers = answers::keeping(user).await?;
    let mut answered = HashMap::new();

    if !rows.is_empty() {
        if keep_answers == AnswerKeeping::On {
            answered = answers::of_topic(skill_map.id).await?;
        }

        history = recent_changes(skill_map.id).await?;

        tallies = card_tallies(skill_map.id).await?;

        concepts = links::concepts_of_topic(skill_map.id).await?;

        if !concepts.is_empty() {
            elsewhere = known_elsewhere(user, skill_map.id).await?;
        }
    }

    let mut rows: HashMap<u64, Subskill> = rows.into_iter().map(|row| (row.id, row)).collect();
    let subskills: Vec<SubskillView> = order
        .iter()
        .filter_map(|id| rows.remove(id))
        .map(|row| {
            let branch = shape.branch(row.id);
            let reached: Vec<f64> = branch
                .iter()
                .filter(|id| !parts.contains_key(id))
                .filter_map(|id| levels.get(id))
                .map(|level| f64::from((*level).clamp(0, target)) / f64::from(target))
                .collect();
            let cards = branch
                .iter()
                .filter_map(|id| tallies.get(id))
                .fold(Tally::default(), |sum, tally| sum.plus(tally))
                .stats();
            let answers = branch
                .iter()
                .filter(|id| **id != row.id)
                .filter_map(|id| answered.get(id))
                .fold(
                    answered.get(&row.id).cloned().unwrap_or_default(),
                    AnswerSummary::counting,
                );

            let own_concepts = concepts.remove(&row.id).unwrap_or_default();

            SubskillView {
                id: row.id,
                parent_id: row.parent_id,
                depth: u8::try_from(shape.depth(row.id)).unwrap_or(u8::MAX),
                has_parts: parts.contains_key(&row.id),
                requires: shape.requires.get(&row.id).cloned().unwrap_or_default(),
                requires_elsewhere: elsewhere_required.remove(&row.id).unwrap_or_default(),
                progress: reached.iter().sum::<f64>() / reached.len().max(1) as f64,
                level: rolled.get(&row.id).copied().unwrap_or(row.level),
                diagnosed_level: row.diagnosed_level,
                concept: own_concepts.first().map(|(_, name)| name.clone()),
                concepts: if own_concepts.len() > 1 {
                    own_concepts.iter().map(|(_, name)| name.clone()).collect()
                } else {
                    Vec::new()
                },
                notes: row.notes.clone(),
                mastered_at: row.mastered_at,
                history: history.remove(&row.id).unwrap_or_default(),
                cards,
                known_elsewhere: own_concepts
                    .iter()
                    .flat_map(|(concept_id, _)| elsewhere.get(concept_id).cloned().unwrap_or_default())
                    .collect(),
                answers,
                name: row.name,
            }
        })
        .collect();

    let rated: Vec<f64> = subskills
        .iter()
        .filter(|subskill| !subskill.has_parts)
        .map(|subskill| f64::from(subskill.level.clamp(0, target)) / f64::from(target))
        .collect();

    Ok(Overview {
        next_subskill: next
            .and_then(|id| subskills.iter().find(|subskill| subskill.id == id))
            .map(|subskill| subskill.name.clone()),
        overall_progress: rated.iter().sum::<f64>() / rated.len().max(1) as f64,
        subskills,
        related: related(user, &skill_map.areas.0, Some(skill_map.id)).await?,
        next,
        keep_answers,
    })
}

pub async fn related(user: &User, areas: &[String], except: Option<u64>) -> laravel::Result<Related> {
    let keys: HashSet<String> = areas.iter().map(|area| name_key(area)).collect();
    let mut topics = Vec::new();

    if !keys.is_empty() {
        let sharing: Vec<(u64, TopicSummary)> = summaries(user)
            .await?
            .into_iter()
            .filter(|(id, _)| Some(*id) != except)
            .filter(|(_, summary)| summary.areas.iter().any(|area| keys.contains(&name_key(area))))
            .take(RELATED_TOPICS_SHOWN)
            .collect();
        let mut strongest = strongest(sharing.iter().map(|(id, _)| *id).collect()).await?;

        topics = sharing
            .into_iter()
            .map(|(id, summary)| TopicSummary {
                strongest: strongest.remove(&id).unwrap_or_default(),
                ..summary
            })
            .collect();
    }

    Ok(Related {
        topics,
        concepts: concepts(user).await?,
    })
}

#[derive(db::FromRow)]
struct StrongestRow {
    skill_map_id: i64,
    name: String,
    level: i16,
    concept: Option<String>,
}

/// Each topic's subskills above level zero, the highest first, up to a number per topic.
async fn strongest(skill_map_ids: Vec<u64>) -> laravel::Result<HashMap<u64, Vec<Strongest>>> {
    let mut strongest: HashMap<u64, Vec<Strongest>> = HashMap::new();

    if skill_map_ids.is_empty() {
        return Ok(strongest);
    }

    let shown = STRONGEST_SHOWN as u64;
    let rows = db::query!(
        "SELECT skill_map_id, name, level, concept FROM (
             SELECT subskills.skill_map_id, subskills.name, subskills.level, concepts.name AS concept,
                    row_number() OVER (
                        PARTITION BY subskills.skill_map_id ORDER BY subskills.level DESC, subskills.id
                    ) AS place
             FROM subskills
             LEFT JOIN concepts ON concepts.id = subskills.concept_id
             WHERE subskills.skill_map_id IN ({...skill_map_ids}) AND subskills.level > 0
         ) AS ranked
         WHERE place <= {shown}
         ORDER BY skill_map_id, place"
    )
    .select_as::<StrongestRow>()
    .await?;

    for row in rows {
        strongest
            .entry(row.skill_map_id.unsigned_abs())
            .or_default()
            .push(Strongest {
                name: row.name,
                level: row.level,
                concept: row.concept,
            });
    }

    Ok(strongest)
}

#[derive(db::FromRow)]
struct ElsewhereRow {
    concept_id: i64,
    concept: String,
    topic: String,
    subskill: String,
    level: i16,
}

/// Where the concepts of a topic's subskills are known in the learner's other topics, the highest
/// levels first, up to a number per concept.
async fn known_elsewhere(user: &User, skill_map_id: u64) -> laravel::Result<HashMap<u64, Vec<KnownElsewhere>>> {
    let user_id = user.id;
    let shown = KNOWN_ELSEWHERE_SHOWN as u64;
    let rows = db::query!(
        "SELECT concept_id, concept, topic, subskill, level FROM (
             SELECT links.concept_id, concepts.name AS concept, skill_maps.topic, subskills.name AS subskill,
                    subskills.level,
                    row_number() OVER (
                        PARTITION BY links.concept_id ORDER BY subskills.level DESC, subskills.id
                    ) AS place
             FROM subskill_concepts AS links
             JOIN subskills ON subskills.id = links.subskill_id
             JOIN concepts ON concepts.id = links.concept_id
             JOIN skill_maps ON skill_maps.id = subskills.skill_map_id
             WHERE links.user_id = {user_id}
               AND subskills.skill_map_id <> {skill_map_id}
               AND links.concept_id IN (
                   SELECT here.concept_id
                   FROM subskill_concepts AS here
                   JOIN subskills AS own ON own.id = here.subskill_id
                   WHERE own.skill_map_id = {skill_map_id}
               )
         ) AS ranked
         WHERE place <= {shown}
         ORDER BY concept_id, place"
    )
    .select_as::<ElsewhereRow>()
    .await?;

    let mut elsewhere: HashMap<u64, Vec<KnownElsewhere>> = HashMap::new();
    for row in rows {
        elsewhere
            .entry(row.concept_id.unsigned_abs())
            .or_default()
            .push(KnownElsewhere {
                concept: row.concept,
                topic: row.topic,
                subskill: row.subskill,
                level: row.level,
            });
    }

    Ok(elsewhere)
}

#[derive(db::FromRow)]
struct ConceptRow {
    name: String,
    level: i64,
    tested: bool,
    topics: String,
}

async fn concepts(user: &User) -> laravel::Result<Vec<ConceptSummary>> {
    let user_id = user.id;
    let rows = db::query!(
        "SELECT concepts.name AS name, MAX(subskills.level)::int8 AS level,
                bool_or(subskills.level > 0 OR subskills.diagnosed_level IS NOT NULL) AS tested,
                jsonb_agg(DISTINCT skill_maps.topic)::text AS topics
         FROM concepts
         JOIN subskill_concepts ON subskill_concepts.concept_id = concepts.id
         JOIN subskills ON subskills.id = subskill_concepts.subskill_id
         JOIN skill_maps ON skill_maps.id = subskills.skill_map_id
         WHERE concepts.user_id = {user_id}
         GROUP BY concepts.id, concepts.name
         ORDER BY MAX(subskills.updated_at) DESC, concepts.id
         LIMIT {CONCEPTS_SHOWN}"
    )
    .select_as::<ConceptRow>()
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| ConceptSummary {
            name: row.name,
            level: row.level,
            tested: row.tested,
            topics: serde_json::from_str(&row.topics).unwrap_or_default(),
        })
        .collect())
}

#[derive(db::FromRow)]
struct ChangeRow {
    subskill_id: i64,
    level: i16,
    source: LevelSource,
    created_at: Timestamp,
}

/// The latest level changes of each of a topic's subskills, oldest first.
async fn recent_changes(skill_map_id: u64) -> laravel::Result<HashMap<u64, Vec<LevelChange>>> {
    let shown = HISTORY_SHOWN;
    let rows = db::query!(
        "SELECT subskill_id, level, source, created_at FROM (
             SELECT subskill_levels.subskill_id, subskill_levels.level, subskill_levels.source,
                    subskill_levels.created_at, subskill_levels.id,
                    row_number() OVER (
                        PARTITION BY subskill_levels.subskill_id
                        ORDER BY subskill_levels.created_at DESC, subskill_levels.id DESC
                    ) AS recency
             FROM subskill_levels
             JOIN subskills ON subskills.id = subskill_levels.subskill_id
             WHERE subskills.skill_map_id = {skill_map_id}
         ) AS changes
         WHERE recency <= {shown}
         ORDER BY created_at, id"
    )
    .select_as::<ChangeRow>()
    .await?;

    let mut history: HashMap<u64, Vec<LevelChange>> = HashMap::new();
    for row in rows {
        history
            .entry(row.subskill_id.unsigned_abs())
            .or_default()
            .push(LevelChange {
                level: row.level,
                source: row.source,
                at: row.created_at,
            });
    }

    Ok(history)
}

#[derive(db::FromRow)]
struct TallyRow {
    subskill_id: i64,
    total: i64,
    new: i64,
    due: i64,
    lapses: i64,
    graded: i64,
    remembered: i64,
}

/// A subskill's own cards, counted so a branch's can be added up.
#[derive(Clone, Copy, Debug, Default)]
struct Tally {
    total: i64,
    new: i64,
    due: i64,
    lapses: i64,
    graded: i64,
    remembered: i64,
}

impl Tally {
    fn plus(self, other: &Tally) -> Tally {
        Tally {
            total: self.total.saturating_add(other.total),
            new: self.new.saturating_add(other.new),
            due: self.due.saturating_add(other.due),
            lapses: self.lapses.saturating_add(other.lapses),
            graded: self.graded.saturating_add(other.graded),
            remembered: self.remembered.saturating_add(other.remembered),
        }
    }

    fn stats(self) -> CardStats {
        CardStats {
            total: self.total,
            new: self.new,
            due: self.due,
            lapses: self.lapses,
            retention: (self.graded != 0).then(|| self.remembered as f64 / self.graded as f64),
        }
    }
}

async fn card_tallies(skill_map_id: u64) -> laravel::Result<HashMap<u64, Tally>> {
    let now = laravel::now().timestamp();
    let tutor = CardSource::Tutor;
    let rows = db::query!(
        "WITH graded AS (
             SELECT reviewed.subskill_id AS subskill_id,
                    COUNT(*) AS graded,
                    COUNT(*) FILTER (WHERE card_history.grade > 1) AS remembered
             FROM card_history
             JOIN cards AS reviewed ON reviewed.id = card_history.card_id
             JOIN subskills ON subskills.id = reviewed.subskill_id
             WHERE subskills.skill_map_id = {skill_map_id}
               AND card_history.retrievability IS NOT NULL
               AND card_history.source <> {tutor}
             GROUP BY reviewed.subskill_id
         )
         SELECT cards.subskill_id AS subskill_id,
                COUNT(*) AS total,
                COUNT(*) FILTER (WHERE card_state.reps = 0) AS new,
                COUNT(*) FILTER (WHERE card_state.reps > 0 AND card_state.due_at <= {now}) AS due,
                COALESCE(SUM(card_state.lapses), 0)::int8 AS lapses,
                COALESCE(MAX(graded.graded), 0)::int8 AS graded,
                COALESCE(MAX(graded.remembered), 0)::int8 AS remembered
         FROM cards
         JOIN card_state ON card_state.card_id = cards.id
         JOIN subskills ON subskills.id = cards.subskill_id
         LEFT JOIN graded ON graded.subskill_id = cards.subskill_id
         WHERE subskills.skill_map_id = {skill_map_id}
         GROUP BY cards.subskill_id"
    )
    .select_as::<TallyRow>()
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.subskill_id.unsigned_abs(),
                Tally {
                    total: row.total,
                    new: row.new,
                    due: row.due,
                    lapses: row.lapses,
                    graded: row.graded,
                    remembered: row.remembered,
                },
            )
        })
        .collect())
}

fn distinct_names(names: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();

    names
        .iter()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty() && seen.insert(name_key(name)))
        .collect()
}

/// The concepts an entry names: `concepts` with `concept` first, or `concept` alone. `None` when
/// it names neither, which keeps the ones saved.
fn named_concepts(entry: &SubskillEntry) -> Option<Vec<String>> {
    let main = entry.concept.iter().cloned();

    match &entry.concepts {
        Some(names) => Some(distinct_names(&main.chain(names.iter().cloned()).collect::<Vec<_>>())),
        None => entry.concept.as_ref().map(|name| vec![name.clone()]),
    }
}
