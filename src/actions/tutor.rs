use std::collections::{HashMap, HashSet};

use laravel::db::{self, Json};
use laravel::model::{create, update};
use laravel::time::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::actions::cards::{self, NewCard};
use crate::actions::{decks, reviews};
use crate::models::{
    Card, CardSource, CardState, Concept, LevelSource, SkillMap, Subskill, SubskillEntry, SubskillLevel, User, name_key,
};
use crate::support::counts;
use crate::support::names::Name;
use crate::support::scheduling::Grade;

const HIGHEST_LEVEL: u8 = 5;
pub const MOST_SKILL_MAPS: u64 = 1_000;
pub const MOST_SUBSKILLS: usize = 200;
pub const MOST_AREAS: usize = 10;
const HISTORY_SHOWN: i64 = 30;
const CONCEPTS_SHOWN: i64 = 300;
const STRONGEST_SHOWN: usize = 10;
const MOST_CREDITED_PER_SAVE: usize = 1_000;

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
    /// Send these to save each subskill's level.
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
    /// Cards for what the learner missed, or for a subskill that just reached mastery.
    #[serde(default)]
    pub cards: Vec<TutorCard>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Saved {
    pub skill_map: SkillMap,
    pub cards_created: usize,
    /// Subskills that reached the mastery level in this update and now belong in the SRS deck.
    pub newly_mastered: Vec<String>,
    pub complete: bool,
    /// Existing cards at or below a subskill's new level that were new or due, now reviewed as
    /// known instead of asked.
    pub cards_credited: usize,
    #[serde(flatten)]
    pub overview: Overview,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Overview {
    pub subskills: Vec<SubskillView>,
    pub related: Related,
}

#[derive(Clone, Debug, Serialize)]
pub struct SubskillView {
    pub id: u64,
    pub name: String,
    pub level: i16,
    /// Where the latest diagnostic placed it.
    pub diagnosed_level: Option<i16>,
    pub concept: Option<String>,
    pub notes: Option<String>,
    pub mastered_at: Option<Timestamp>,
    /// Level changes, oldest first.
    pub history: Vec<LevelChange>,
    pub cards: CardStats,
    /// The same concept in the learner's other topics.
    pub known_elsewhere: Vec<KnownElsewhere>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LevelChange {
    pub level: i16,
    pub source: LevelSource,
    pub at: Timestamp,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct CardStats {
    pub total: i64,
    pub new: i64,
    pub due: i64,
    pub lapses: i64,
    /// Share of the learner's own reviews of these cards that weren't Again.
    pub retention: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct KnownElsewhere {
    pub topic: String,
    pub subskill: String,
    pub level: i16,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Related {
    /// The learner's other topics that share an area with this one.
    pub topics: Vec<TopicSummary>,
    /// Concepts the learner has, with their highest level and the topics that teach them. Reuse
    /// these names so knowledge links across topics.
    pub concepts: Vec<ConceptSummary>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TopicSummary {
    pub topic: String,
    pub areas: Vec<String>,
    pub subskills: usize,
    pub mastered: usize,
    pub target_level: i16,
    pub complete: bool,
    pub updated_at: Timestamp,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub strongest: Vec<SubskillEntry>,
}

impl TopicSummary {
    fn new(skill_map: &SkillMap, with_strongest: bool) -> Self {
        let entries = &skill_map.subskills.0;
        let mut strongest = Vec::new();

        if with_strongest {
            strongest = entries.iter().filter(|entry| entry.level > 0).cloned().collect();
            strongest.sort_by_key(|entry| std::cmp::Reverse(entry.level));
            strongest.truncate(STRONGEST_SHOWN);
        }

        Self {
            topic: skill_map.topic.clone(),
            areas: skill_map.areas.0.clone(),
            subskills: entries.len(),
            mastered: entries.iter().filter(|entry| entry.is_mastered()).count(),
            target_level: skill_map.target_level,
            complete: is_complete(entries, skill_map.target_level),
            updated_at: skill_map.updated_at,
            strongest,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ConceptSummary {
    pub name: String,
    pub level: i64,
    pub topics: Vec<String>,
}

pub async fn find(user: &User, topic: &str) -> laravel::Result<Option<SkillMap>> {
    SkillMap::first_where(SkillMap::user_id.eq(user.id) & SkillMap::topic.eq(topic.trim())).await
}

pub async fn topics(user: &User) -> laravel::Result<Vec<TopicSummary>> {
    let skill_maps = user.skill_maps().order_by(SkillMap::updated_at.desc()).get().await?;

    Ok(skill_maps
        .iter()
        .map(|skill_map| TopicSummary::new(skill_map, false))
        .collect())
}

pub async fn save(user: &User, topic: &str, progress: Progress) -> laravel::Result<Saved> {
    let existing = find(user, topic).await?;

    if existing.is_none() {
        counts::hold(user.id).await?;
    }

    if existing.is_none() && user.skill_maps().count().await? >= MOST_SKILL_MAPS {
        return Err(laravel::abort_with(
            422,
            format!("A learner may have up to {MOST_SKILL_MAPS} tutoring topics. Continue an existing one."),
        ));
    }

    let mut entries = existing
        .as_ref()
        .map(|skill_map| skill_map.subskills.0.clone())
        .unwrap_or_default();
    let mut newly_mastered = Vec::new();
    let mut reported_entries = Vec::new();

    for mut reported in progress.subskills {
        reported.name = reported.name.trim().to_owned();
        reported.level = reported.level.min(HIGHEST_LEVEL);
        reported.concept = reported
            .concept
            .map(|concept| concept.trim().to_owned())
            .filter(|concept| !concept.is_empty());

        match entries
            .iter_mut()
            .find(|known| known.name.eq_ignore_ascii_case(&reported.name))
        {
            Some(known) => {
                if reported.is_mastered() && !known.is_mastered() {
                    newly_mastered.push(known.name.clone());
                }

                known.level = reported.level;
                known.notes = reported.notes.clone().or(known.notes.take());
                known.concept = reported.concept.clone().or(known.concept.take());
            }
            None => {
                if reported.is_mastered() {
                    newly_mastered.push(reported.name.clone());
                }

                entries.push(reported.clone());
            }
        }

        reported_entries.push(reported);
    }

    if entries.len() > MOST_SUBSKILLS {
        return Err(laravel::abort_with(
            422,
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
        return Err(laravel::abort_with(
            422,
            format!(
                "A card names the subskill \"{name}\", which isn't on this topic's map. Send it in `subskills` too."
            ),
        ));
    }

    let mut skill_map = match existing {
        Some(skill_map) => skill_map,
        None => {
            SkillMap::first_or_create(
                SkillMap::user_id.eq(user.id) & SkillMap::topic.eq(topic.trim()),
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
    let complete = is_complete(&entries, target_level);

    update!(skill_map {
        subskills: Json(entries),
        target_level,
        notes,
        areas: Json(areas)
    })
    .await?;

    let (rows, raised) = save_subskills(user, &skill_map, &reported_entries).await?;

    let mut cards_created = 0;
    let mut created = HashSet::new();

    if !progress.cards.is_empty() {
        let refused = |message: String| laravel::abort_with(422, message);
        let topic = Name::new(&skill_map.topic).map_err(|error| refused(error.to_string()))?;
        let notes = cards::checked(progress.cards.iter().map(|card| card.card.clone()).collect()).map_err(refused)?;
        let deck = decks::find_or_create(user, &Name::after("Tutor: ", &topic)).await?;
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
        let made = cards::create(&deck, notes, CardSource::Tutor).await?;
        let mut made_ids = made.iter().map(|card| card.id);

        for (subskill_id, level, count) in links {
            let ids: Vec<u64> = made_ids.by_ref().take(count).collect();

            created.extend(ids.iter().copied());

            if subskill_id.is_some() || level.is_some() {
                update!(Card::query().filter(Card::id.is_in(ids)) { subskill_id, level }).await?;
            }
        }

        cards_created = made.len();

        update!(skill_map { deck_id: deck.id }).await?;
    }

    let cards_credited = credit(user, &raised, &created).await?;
    let overview = overview(user, &skill_map).await?;

    Ok(Saved {
        skill_map,
        cards_created,
        newly_mastered,
        complete,
        cards_credited,
        overview,
    })
}

/// Writes the reported levels to the subskill rows and their history. Returns the topic's rows by
/// name key, and the subskills whose easier cards are now known: those whose level rose, or that a
/// diagnostic or review just placed.
async fn save_subskills(
    user: &User,
    skill_map: &SkillMap,
    reported: &[SubskillEntry],
) -> laravel::Result<(HashMap<String, Subskill>, Vec<(u64, i16)>)> {
    let mut rows: HashMap<String, Subskill> = Subskill::query()
        .filter(Subskill::skill_map_id.eq(skill_map.id))
        .get()
        .await?
        .into_iter()
        .map(|row| (row.key.clone(), row))
        .collect();
    let mut raised = Vec::new();

    for entry in reported {
        let key = name_key(&entry.name);
        let level = i16::from(entry.level);
        let placed = matches!(entry.source, Some(LevelSource::Diagnostic | LevelSource::Review));
        let concept_id = match &entry.concept {
            Some(name) => Some(concept(user, name).await?.id),
            None => None,
        };
        let mastered_at = |earlier: Option<Timestamp>| {
            entry
                .is_mastered()
                .then(|| earlier.unwrap_or_else(|| laravel::now().timestamp()))
        };

        let (row, changed) = match rows.remove(&key) {
            Some(mut row) => {
                let earlier = row.level;
                let diagnosed_level = if entry.source == Some(LevelSource::Diagnostic) {
                    Some(level)
                } else {
                    row.diagnosed_level
                };
                let notes = entry.notes.clone().or(row.notes.clone());
                let concept_id = concept_id.or(row.concept_id);
                let mastered_at = mastered_at(row.mastered_at);

                update!(row {
                    level,
                    diagnosed_level,
                    notes,
                    concept_id,
                    mastered_at
                })
                .await?;

                if level > earlier || placed {
                    raised.push((row.id, level));
                }

                (row, earlier != level)
            }
            None => {
                let row = create!(Subskill {
                    user_id: user.id,
                    skill_map_id: skill_map.id,
                    concept_id,
                    name: entry.name.clone(),
                    key: key.clone(),
                    level,
                    diagnosed_level: (entry.source == Some(LevelSource::Diagnostic)).then_some(level),
                    notes: entry.notes.clone(),
                    mastered_at: mastered_at(None),
                })
                .await?;

                (row, true)
            }
        };

        if changed || entry.source.is_some() {
            create!(SubskillLevel {
                user_id: user.id,
                subskill_id: row.id,
                level,
                source: entry.source.unwrap_or_default(),
                created_at: laravel::now().timestamp(),
            })
            .await?;
        }

        rows.insert(key, row);
    }

    Ok((rows, raised))
}

async fn concept(user: &User, name: &str) -> laravel::Result<Concept> {
    let key = name_key(name);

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
    let mut rows = Subskill::query()
        .filter(Subskill::skill_map_id.eq(skill_map.id))
        .with(Subskill::concept)
        .get()
        .await?;
    let position = |row: &Subskill| {
        skill_map
            .subskills
            .0
            .iter()
            .position(|entry| name_key(&entry.name) == row.key)
            .unwrap_or(usize::MAX)
    };
    rows.sort_by_key(|row| (position(row), row.id));

    let ids: Vec<u64> = rows.iter().map(|row| row.id).collect();
    let mut history: HashMap<u64, Vec<LevelChange>> = HashMap::new();
    let mut stats = HashMap::new();
    let mut elsewhere: HashMap<u64, Vec<KnownElsewhere>> = HashMap::new();

    if !ids.is_empty() {
        history = recent_changes(skill_map.id).await?;

        stats = card_stats(skill_map.id).await?;

        let concept_ids: Vec<u64> = rows.iter().filter_map(|row| row.concept_id).collect();

        if !concept_ids.is_empty() {
            for other in Subskill::query()
                .filter(
                    Subskill::user_id.eq(user.id)
                        & Subskill::concept_id.is_in(concept_ids)
                        & Subskill::skill_map_id.ne(skill_map.id),
                )
                .with(Subskill::skill_map)
                .order_by(Subskill::level.desc())
                .get()
                .await?
            {
                if let Some(concept_id) = other.concept_id {
                    elsewhere.entry(concept_id).or_default().push(KnownElsewhere {
                        topic: other.skill_map.topic.clone(),
                        subskill: other.name.clone(),
                        level: other.level,
                    });
                }
            }
        }
    }

    let subskills = rows
        .into_iter()
        .map(|row| {
            let changes = history.remove(&row.id).unwrap_or_default();

            SubskillView {
                id: row.id,
                level: row.level,
                diagnosed_level: row.diagnosed_level,
                concept: row.concept.as_ref().map(|concept| concept.name.clone()),
                notes: row.notes.clone(),
                mastered_at: row.mastered_at,
                history: changes,
                cards: stats.remove(&row.id).unwrap_or_default(),
                known_elsewhere: row
                    .concept_id
                    .and_then(|concept_id| elsewhere.get(&concept_id).cloned())
                    .unwrap_or_default(),
                name: row.name,
            }
        })
        .collect();

    Ok(Overview {
        subskills,
        related: related(user, &skill_map.areas.0, Some(skill_map.id)).await?,
    })
}

pub async fn related(user: &User, areas: &[String], except: Option<u64>) -> laravel::Result<Related> {
    let keys: HashSet<String> = areas.iter().map(|area| name_key(area)).collect();
    let topics = if keys.is_empty() {
        Vec::new()
    } else {
        user.skill_maps()
            .order_by(SkillMap::updated_at.desc())
            .get()
            .await?
            .iter()
            .filter(|skill_map| Some(skill_map.id) != except)
            .filter(|skill_map| skill_map.areas.0.iter().any(|area| keys.contains(&name_key(area))))
            .map(|skill_map| TopicSummary::new(skill_map, true))
            .collect()
    };

    Ok(Related {
        topics,
        concepts: concepts(user).await?,
    })
}

#[derive(db::FromRow)]
struct ConceptRow {
    name: String,
    level: i64,
    topics: String,
}

async fn concepts(user: &User) -> laravel::Result<Vec<ConceptSummary>> {
    let user_id = user.id;
    let rows = db::query!(
        "SELECT concepts.name AS name, MAX(subskills.level)::int8 AS level,
                jsonb_agg(DISTINCT skill_maps.topic)::text AS topics
         FROM concepts
         JOIN subskills ON subskills.concept_id = concepts.id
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
struct StatsRow {
    subskill_id: i64,
    total: i64,
    new: i64,
    due: i64,
    lapses: i64,
    retention: Option<f64>,
}

async fn card_stats(skill_map_id: u64) -> laravel::Result<HashMap<u64, CardStats>> {
    let now = laravel::now().timestamp();
    let tutor = CardSource::Tutor;
    let rows = db::query!(
        "SELECT cards.subskill_id AS subskill_id,
                COUNT(*) AS total,
                COUNT(*) FILTER (WHERE card_state.reps = 0) AS new,
                COUNT(*) FILTER (WHERE card_state.reps > 0 AND card_state.due_at <= {now}) AS due,
                COALESCE(SUM(card_state.lapses), 0)::int8 AS lapses,
                (SELECT AVG(CASE WHEN card_history.grade > 1 THEN 1.0 ELSE 0.0 END)::float8
                 FROM card_history
                 JOIN cards AS reviewed ON reviewed.id = card_history.card_id
                 WHERE reviewed.subskill_id = cards.subskill_id
                   AND card_history.retrievability IS NOT NULL
                   AND card_history.source <> {tutor}) AS retention
         FROM cards
         JOIN card_state ON card_state.card_id = cards.id
         JOIN subskills ON subskills.id = cards.subskill_id
         WHERE subskills.skill_map_id = {skill_map_id}
         GROUP BY cards.subskill_id"
    )
    .select_as::<StatsRow>()
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.subskill_id.unsigned_abs(),
                CardStats {
                    total: row.total,
                    new: row.new,
                    due: row.due,
                    lapses: row.lapses,
                    retention: row.retention,
                },
            )
        })
        .collect())
}

fn is_complete(entries: &[SubskillEntry], target_level: i16) -> bool {
    !entries.is_empty() && entries.iter().all(|entry| i16::from(entry.level) >= target_level)
}

fn distinct_names(names: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();

    names
        .iter()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty() && seen.insert(name_key(name)))
        .collect()
}
