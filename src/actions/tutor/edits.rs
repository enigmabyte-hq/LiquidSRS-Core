//! Renaming and deleting a learner's topics and subskills. Cards made for them stay in their
//! decks; a deleted subskill's cards are only unlinked from it.

use std::collections::{HashMap, HashSet};

use laravel::db::{self, Json};
use laravel::model::update;

use super::{check_room, find, roll_up, shape_of};
use crate::actions::refusals::refuse;
use crate::models::{SkillMap, Subskill, SubskillEntry, SubskillPrerequisite, User, name_key};
use crate::support::counts;
use crate::support::names::Name;

/// Renames one of the learner's topics. Its subskills, history and deck stay. Returns `None` for a
/// topic that isn't theirs.
pub async fn rename(user: &User, skill_map_id: u64, name: &Name) -> laravel::Result<Option<SkillMap>> {
    db::transaction(async |_| {
        counts::hold(user.id).await?;

        let Some(mut skill_map) = owned_topic(user, skill_map_id).await? else {
            return Ok(None);
        };
        if find(user, name.as_str())
            .await?
            .is_some_and(|other| other.id != skill_map.id)
        {
            return Err(refuse(format!("There is already a topic named \"{name}\".")));
        }

        update!(skill_map { topic: name.as_str() }).await?;

        Ok(Some(skill_map))
    })
    .await
}

/// Deletes one of the learner's topics with its subskills, their history and kept answers. Its
/// cards stay in their deck. Says whether there was such a topic.
pub async fn delete(user: &User, skill_map_id: u64) -> laravel::Result<bool> {
    db::transaction(async |_| {
        let Some(skill_map) = owned_topic(user, skill_map_id).await? else {
            return Ok(false);
        };

        SkillMap::query().filter(SkillMap::id.eq(skill_map.id)).delete().await?;

        Ok(true)
    })
    .await
}

/// Renames one of the learner's subskills. Its level, history, parts, prerequisites and cards
/// stay. Returns `None` for a subskill that isn't theirs.
pub async fn rename_subskill(user: &User, subskill_id: u64, name: &Name) -> laravel::Result<Option<Subskill>> {
    db::transaction(async |_| {
        counts::hold(user.id).await?;

        let Some(mut row) = owned_subskill(user, subskill_id).await? else {
            return Ok(None);
        };
        let old = row.key.clone();
        let key = name_key(name.as_str());

        if Subskill::first_where(Subskill::skill_map_id.eq(row.skill_map_id) & Subskill::key.eq(key.as_str()))
            .await?
            .is_some_and(|other| other.id != row.id)
        {
            return Err(refuse(format!(
                "There is already a subskill named \"{name}\" in this topic."
            )));
        }

        update!(row {
            name: name.as_str(),
            key: key.as_str(),
        })
        .await?;

        let renamed = |text: &mut String| {
            if name_key(text) == old {
                *text = name.as_str().to_owned();
            }
        };
        rewrite_entries(row.skill_map_id, |entries| {
            for entry in entries.iter_mut() {
                renamed(&mut entry.name);
                entry.parent.iter_mut().for_each(renamed);
                entry.requires.iter_mut().flatten().for_each(renamed);
            }
        })
        .await?;

        check_room(user).await?;

        Ok(Some(row))
    })
    .await
}

/// Deletes one of the learner's subskills with its parts, at any depth, and their history and
/// kept answers. Those above it take their levels from the parts that are left. Returns how many
/// subskills went, or `None` for a subskill that isn't theirs.
pub async fn delete_subskill(user: &User, subskill_id: u64) -> laravel::Result<Option<usize>> {
    db::transaction(async |_| {
        counts::hold(user.id).await?;

        let Some(row) = owned_subskill(user, subskill_id).await? else {
            return Ok(None);
        };
        let skill_map_id = row.skill_map_id;
        let (rows, prerequisites) = topic_rows(skill_map_id).await?;
        let branch: HashSet<u64> = shape_of(rows.values(), &prerequisites)
            .branch(row.id)
            .into_iter()
            .collect();
        let gone: HashSet<String> = rows
            .values()
            .filter(|row| branch.contains(&row.id))
            .map(|row| row.key.clone())
            .collect();

        // The parts and prerequisites go with it, through their foreign keys.
        Subskill::query().filter(Subskill::id.eq(row.id)).delete().await?;

        let (mut rows, prerequisites) = topic_rows(skill_map_id).await?;
        roll_up(&shape_of(rows.values(), &prerequisites), &mut rows).await?;

        rewrite_entries(skill_map_id, |entries| {
            entries.retain(|entry| !gone.contains(&name_key(&entry.name)));
            for entry in entries.iter_mut() {
                if let Some(level) = rows.get(&name_key(&entry.name)).map(|row| row.level) {
                    entry.level = u8::try_from(level).unwrap_or_default();
                }
                if let Some(required) = &mut entry.requires {
                    required.retain(|name| !gone.contains(&name_key(name)));
                }
                if entry.requires.as_ref().is_some_and(Vec::is_empty) {
                    entry.requires = None;
                }
            }
        })
        .await?;

        Ok(Some(branch.len()))
    })
    .await
}

async fn owned_topic(user: &User, skill_map_id: u64) -> laravel::Result<Option<SkillMap>> {
    SkillMap::first_where(SkillMap::id.eq(skill_map_id) & SkillMap::user_id.eq(user.id)).await
}

async fn owned_subskill(user: &User, subskill_id: u64) -> laravel::Result<Option<Subskill>> {
    Subskill::first_where(Subskill::id.eq(subskill_id) & Subskill::user_id.eq(user.id)).await
}

/// A topic's subskills by name key, and its prerequisites.
async fn topic_rows(skill_map_id: u64) -> laravel::Result<(HashMap<String, Subskill>, Vec<SubskillPrerequisite>)> {
    let rows = Subskill::query()
        .filter(Subskill::skill_map_id.eq(skill_map_id))
        .get()
        .await?
        .into_iter()
        .map(|row| (row.key.clone(), row))
        .collect();
    let prerequisites = SubskillPrerequisite::query()
        .filter(SubskillPrerequisite::skill_map_id.eq(skill_map_id))
        .order_by(SubskillPrerequisite::id)
        .get()
        .await?;

    Ok((rows, prerequisites))
}

/// Changes the subskills a topic keeps in the order the tutor sent them.
async fn rewrite_entries(skill_map_id: u64, change: impl FnOnce(&mut Vec<SubskillEntry>)) -> laravel::Result<()> {
    let Some(mut skill_map) = SkillMap::find(skill_map_id).await? else {
        return Ok(());
    };
    let mut entries = skill_map.subskills.0.clone();

    change(&mut entries);
    update!(skill_map {
        subskills: Json(entries)
    })
    .await?;

    Ok(())
}
