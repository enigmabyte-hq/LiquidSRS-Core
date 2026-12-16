//! What ties a subskill to others beyond its place in its topic: the concepts it teaches, and the
//! subskills to learn first, which may be in other topics.

use std::collections::{HashMap, HashSet};

use laravel::db;
use laravel::model::create;
use serde::Serialize;

use super::{check_shape, concept, find, shape_of};
use crate::actions::refusals::refuse;
use crate::models::{
    Elsewhere, MASTERY_LEVEL, SkillMap, Subskill, SubskillConcept, SubskillPrerequisite, User, name_key,
};

/// A subskill of another topic to learn before one of this topic's.
#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct RequiredElsewhere {
    pub id: u64,
    pub topic: String,
    pub subskill: String,
    pub level: i16,
    /// Whether it is at its own topic's target, with every part it has.
    pub ready: bool,
}

/// Gives a subskill these concepts in place of the ones it had, and returns the first, which its
/// row keeps.
pub(super) async fn set_concepts(user: &User, subskill_id: u64, names: &[String]) -> laravel::Result<Option<u64>> {
    SubskillConcept::query()
        .filter(SubskillConcept::subskill_id.eq(subskill_id))
        .delete()
        .await?;

    let mut ids = Vec::new();

    for name in names {
        let concept_id = concept(user, name).await?.id;

        if !ids.contains(&concept_id) {
            create!(SubskillConcept {
                user_id: user.id,
                subskill_id,
                concept_id,
                created_at: laravel::now().timestamp(),
            })
            .await?;
            ids.push(concept_id);
        }
    }

    Ok(ids.first().copied())
}

#[derive(db::FromRow)]
struct ConceptLink {
    subskill_id: i64,
    concept_id: i64,
    name: String,
}

/// The concepts of each of a topic's subskills, by id and name, in the order they were given.
pub(super) async fn concepts_of_topic(skill_map_id: u64) -> laravel::Result<HashMap<u64, Vec<(u64, String)>>> {
    let rows = db::query!(
        "SELECT links.subskill_id AS subskill_id, links.concept_id AS concept_id, concepts.name AS name
         FROM subskill_concepts AS links
         JOIN subskills ON subskills.id = links.subskill_id
         JOIN concepts ON concepts.id = links.concept_id
         WHERE subskills.skill_map_id = {skill_map_id}
         ORDER BY links.id"
    )
    .select_as::<ConceptLink>()
    .await?;

    let mut concepts: HashMap<u64, Vec<(u64, String)>> = HashMap::new();
    for row in rows {
        concepts
            .entry(row.subskill_id.unsigned_abs())
            .or_default()
            .push((row.concept_id.unsigned_abs(), row.name));
    }

    Ok(concepts)
}

/// The learner's subskills that `wanted` names in their other topics, for `needing` in `skill_map`.
pub(super) async fn elsewhere(
    user: &User,
    skill_map: &SkillMap,
    needing: &str,
    wanted: &[Elsewhere],
) -> laravel::Result<Vec<u64>> {
    let mut ids = Vec::new();

    for other in wanted {
        let (topic, subskill) = (other.topic.trim(), other.subskill.trim());
        let Some(found) = find(user, topic).await? else {
            return Err(refuse(format!(
                "\"{needing}\" names \"{subskill}\" in the topic \"{topic}\" as a prerequisite, and the learner has no topic \
of that name."
            )));
        };
        if found.id == skill_map.id {
            return Err(refuse(format!(
                "\"{needing}\" names \"{subskill}\" in its own topic in `requires_elsewhere`. Name it in `requires`."
            )));
        }
        let key = name_key(subskill);
        let Some(row) =
            Subskill::first_where(Subskill::skill_map_id.eq(found.id) & Subskill::key.eq(key.as_str())).await?
        else {
            return Err(refuse(format!(
                "\"{needing}\" names \"{subskill}\" in the topic \"{topic}\" as a prerequisite, and that topic has no such \
subskill."
            )));
        };

        if !ids.contains(&row.id) {
            ids.push(row.id);
        }
    }

    Ok(ids)
}

/// Replaces what a subskill needs first, either in its own topic or, with `elsewhere`, in the
/// learner's other topics. The other side stays as it was.
pub(super) async fn replace_required(
    user: &User,
    row: &Subskill,
    required: &[u64],
    elsewhere: bool,
) -> laravel::Result<()> {
    let kept = SubskillPrerequisite::query()
        .filter(SubskillPrerequisite::subskill_id.eq(row.id))
        .get()
        .await?;
    if kept.is_empty() && required.is_empty() {
        return Ok(());
    }
    let topics: HashMap<u64, u64> = Subskill::query()
        .filter(Subskill::id.is_in(kept.iter().map(|link| link.required_id).collect::<Vec<_>>()))
        .get()
        .await?
        .into_iter()
        .map(|required| (required.id, required.skill_map_id))
        .collect();
    let replaced: Vec<u64> = kept
        .iter()
        .filter(|link| (topics.get(&link.required_id) != Some(&row.skill_map_id)) == elsewhere)
        .map(|link| link.id)
        .collect();

    if !replaced.is_empty() {
        SubskillPrerequisite::query()
            .filter(SubskillPrerequisite::id.is_in(replaced))
            .delete()
            .await?;
    }
    for &required_id in required {
        create!(SubskillPrerequisite {
            user_id: user.id,
            skill_map_id: row.skill_map_id,
            subskill_id: row.id,
            required_id,
            created_at: laravel::now().timestamp(),
        })
        .await?;
    }

    Ok(())
}

#[derive(db::FromRow)]
struct TiedTopic {
    id: i64,
}

/// The learner's topics tied to this one by prerequisites, through any number of topics, with
/// this one.
async fn tied_topics(user_id: u64, skill_map_id: u64) -> laravel::Result<HashSet<u64>> {
    let tied = db::query!(
        "WITH RECURSIVE pairs AS (
             SELECT DISTINCT links.skill_map_id AS needing, required.skill_map_id AS required
             FROM subskill_prerequisites AS links
             JOIN subskills AS required ON required.id = links.required_id
             WHERE links.user_id = {user_id} AND required.skill_map_id <> links.skill_map_id
         ),
         sides AS (
             SELECT needing AS topic, required AS other FROM pairs
             UNION SELECT required, needing FROM pairs
         ),
         tied (id) AS (
             SELECT {skill_map_id}::int8
             UNION SELECT sides.other FROM sides JOIN tied ON sides.topic = tied.id
         )
         SELECT id FROM tied"
    )
    .select_as::<TiedTopic>()
    .await?;

    Ok(tied.into_iter().map(|topic| topic.id.unsigned_abs()).collect())
}

/// Refuses when a subskill would need itself first through prerequisites that cross topics. A
/// topic's own shape is checked as it is saved; this reads every topic tied to it once the change
/// is written, and the refusal undoes the change.
pub(super) async fn check_order(user: &User, skill_map_id: u64) -> laravel::Result<()> {
    let tied: Vec<u64> = tied_topics(user.id, skill_map_id).await?.into_iter().collect();

    if tied.len() < 2 {
        return Ok(());
    }

    let rows = Subskill::query()
        .filter(Subskill::skill_map_id.is_in(tied.clone()))
        .get()
        .await?;
    let prerequisites = SubskillPrerequisite::query()
        .filter(SubskillPrerequisite::skill_map_id.is_in(tied))
        .order_by(SubskillPrerequisite::id)
        .get()
        .await?;

    check_shape(&shape_of(rows.iter(), &prerequisites), rows.iter())
}

#[derive(db::FromRow)]
struct OutsideLink {
    subskill_id: i64,
    required_id: i64,
    skill_map_id: i64,
}

/// What each of a topic's subskills needs first in the learner's other topics.
pub(super) async fn required_elsewhere(skill_map_id: u64) -> laravel::Result<HashMap<u64, Vec<RequiredElsewhere>>> {
    let links = db::query!(
        "SELECT links.subskill_id AS subskill_id, links.required_id AS required_id,
                required.skill_map_id AS skill_map_id
         FROM subskill_prerequisites AS links
         JOIN subskills AS required ON required.id = links.required_id
         WHERE links.skill_map_id = {skill_map_id} AND required.skill_map_id <> {skill_map_id}
         ORDER BY links.id"
    )
    .select_as::<OutsideLink>()
    .await?;
    let mut needed: HashMap<u64, Vec<RequiredElsewhere>> = HashMap::new();

    if links.is_empty() {
        return Ok(needed);
    }

    let topic_ids: HashSet<u64> = links.iter().map(|link| link.skill_map_id.unsigned_abs()).collect();
    let mut standing: HashMap<u64, RequiredElsewhere> = HashMap::new();

    for topic in SkillMap::query()
        .filter(SkillMap::id.is_in(topic_ids.into_iter().collect::<Vec<_>>()))
        .get()
        .await?
    {
        let rows = Subskill::query()
            .filter(Subskill::skill_map_id.eq(topic.id))
            .get()
            .await?;
        let shape = shape_of(rows.iter(), &[]);
        let levels: HashMap<u64, i16> = rows.iter().map(|row| (row.id, row.level)).collect();
        let rolled = shape.rolled_up(&levels, i16::from(MASTERY_LEVEL));

        for row in rows {
            standing.insert(
                row.id,
                RequiredElsewhere {
                    id: row.id,
                    topic: topic.topic.clone(),
                    level: rolled.get(&row.id).copied().unwrap_or(row.level),
                    ready: shape.reached(row.id, &levels, topic.target_level),
                    subskill: row.name,
                },
            );
        }
    }

    for link in links {
        if let Some(required) = standing.get(&link.required_id.unsigned_abs()) {
            needed
                .entry(link.subskill_id.unsigned_abs())
                .or_default()
                .push(required.clone());
        }
    }

    Ok(needed)
}
