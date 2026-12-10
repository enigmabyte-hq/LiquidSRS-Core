use laravel::db::Json;
use laravel::model::{create, update};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::actions::cards::{self, NewCard};
use crate::actions::decks;
use crate::models::{CardSource, SkillMap, Subskill, User};
use crate::support::counts;
use crate::support::names::Name;

const HIGHEST_LEVEL: u8 = 5;
pub const MOST_SKILL_MAPS: u64 = 1_000;
pub const MOST_SUBSKILLS: usize = 200;

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
pub struct Progress {
    /// Send these to save each subskill's level.
    #[serde(default)]
    pub subskills: Vec<Subskill>,
    /// Session notes needed to resume later.
    #[serde(default)]
    pub notes: Option<String>,
    /// The level, from 1 to 5, at which a subskill counts as mastered. 4 by default.
    #[serde(default)]
    pub target_level: Option<u8>,
    /// Cards for what the learner missed, or for a subskill that just reached mastery.
    #[serde(default)]
    pub cards: Vec<NewCard>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Saved {
    pub skill_map: SkillMap,
    pub cards_created: usize,
    /// Subskills that reached the mastery level in this update and now belong in the SRS deck.
    pub newly_mastered: Vec<String>,
    pub complete: bool,
}

pub async fn find(user: &User, topic: &str) -> laravel::Result<Option<SkillMap>> {
    SkillMap::first_where(SkillMap::user_id.eq(user.id) & SkillMap::topic.eq(topic.trim())).await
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

    let mut subskills = existing
        .as_ref()
        .map(|skill_map| skill_map.subskills.0.clone())
        .unwrap_or_default();
    let mut newly_mastered = Vec::new();

    for mut reported in progress.subskills {
        reported.name = reported.name.trim().to_owned();
        reported.level = reported.level.min(HIGHEST_LEVEL);

        match subskills
            .iter_mut()
            .find(|known| known.name.eq_ignore_ascii_case(&reported.name))
        {
            Some(known) => {
                if reported.is_mastered() && !known.is_mastered() {
                    newly_mastered.push(known.name.clone());
                }

                known.level = reported.level;
                known.notes = reported.notes.or(known.notes.take());
            }
            None => {
                if reported.is_mastered() {
                    newly_mastered.push(reported.name.clone());
                }

                subskills.push(reported);
            }
        }
    }

    if subskills.len() > MOST_SUBSKILLS {
        return Err(laravel::abort_with(
            422,
            format!("A topic may have up to {MOST_SUBSKILLS} subskills. Group related ones together."),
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
    let complete = !subskills.is_empty()
        && subskills
            .iter()
            .all(|subskill| i16::from(subskill.level) >= target_level);
    let mut cards_created = 0;

    if !progress.cards.is_empty() {
        let refused = |message: String| laravel::abort_with(422, message);
        let topic = Name::new(&skill_map.topic).map_err(|error| refused(error.to_string()))?;
        let notes = cards::checked(progress.cards).map_err(refused)?;
        let deck = decks::find_or_create(user, &Name::after("Tutor: ", &topic)).await?;

        cards_created = cards::create(&deck, notes, CardSource::Tutor).await?.len();

        update!(skill_map { deck_id: deck.id }).await?;
    }

    update!(skill_map {
        subskills: Json(subskills),
        target_level,
        notes
    })
    .await?;

    Ok(Saved {
        skill_map,
        cards_created,
        newly_mastered,
        complete,
    })
}
