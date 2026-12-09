use laravel::db::Json;
use laravel::model::{create, update};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::actions::cards::{self, NewCard};
use crate::actions::decks;
use crate::models::{CardSource, SkillMap, Subskill, User};

const HIGHEST_LEVEL: u8 = 5;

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
    let mut skill_map = SkillMap::first_or_create(
        SkillMap::user_id.eq(user.id) & SkillMap::topic.eq(topic.trim()),
        create!(SkillMap { .. }),
    )
    .await?;

    let mut subskills = skill_map.subskills.0.clone();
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
        let deck = decks::find_or_create(user, &format!("Tutor: {}", skill_map.topic)).await?;

        cards_created = cards::create(&deck, progress.cards, CardSource::Tutor).await?.len();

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
