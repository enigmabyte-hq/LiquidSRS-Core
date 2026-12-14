//! Renaming, moving and deleting a learner's topics and subskills. Cards made for them stay in
//! their decks; a deleted subskill's cards are only unlinked from it.

use std::collections::{HashMap, HashSet};

use laravel::db::{self, Json};
use laravel::model::{create, update};

use super::{MOST_SKILL_MAPS, MOST_SUBSKILLS, check_room, check_shape, find, roll_up, shape_of};
use crate::actions::refusals::{Limit, over, refuse};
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

/// Moves one of the learner's subskills, with its parts, under `under` in the topic named `to`,
/// or to that topic's top level. A topic of that name is started when there is none, with this
/// topic's areas, target level and deck. Levels, history, kept answers and cards move with it,
/// prerequisites that would link two topics are dropped, and the subskills above where it was and
/// where it goes take their levels from their parts again. Returns how many subskills moved, or
/// `None` for a subskill that isn't theirs.
pub async fn move_subskill(
    user: &User,
    subskill_id: u64,
    to: &Name,
    under: Option<&Name>,
) -> laravel::Result<Option<usize>> {
    db::transaction(async |_| {
        counts::hold(user.id).await?;

        let Some(row) = owned_subskill(user, subskill_id).await? else {
            return Ok(None);
        };
        let (moved, _) = move_branch(user, row, to, under, true).await?;

        check_room(user).await?;

        Ok(Some(moved))
    })
    .await
}

/// Moves one of the learner's topics into the topic named `to`, as a subskill of its name under
/// `under` or at the top, holding all of the topic's subskills. Its notes become that subskill's
/// notes. A topic of that name is started when there is none, with this topic's areas, target
/// level and deck. Levels, history, kept answers and cards move with it. Returns the topic it
/// joined, or `None` for a topic that isn't theirs.
pub async fn move_topic(
    user: &User,
    skill_map_id: u64,
    to: &Name,
    under: Option<&Name>,
) -> laravel::Result<Option<SkillMap>> {
    db::transaction(async |_| {
        counts::hold(user.id).await?;

        let Some(source) = owned_topic(user, skill_map_id).await? else {
            return Ok(None);
        };
        if find(user, to.as_str())
            .await?
            .is_some_and(|other| other.id == source.id)
        {
            return Err(refuse(format!(
                "The topic \"{}\" can't be moved into itself.",
                source.topic
            )));
        }
        let key = name_key(&source.topic);
        if Subskill::first_where(Subskill::skill_map_id.eq(source.id) & Subskill::key.eq(key.as_str()))
            .await?
            .is_some()
        {
            return Err(refuse(format!(
                "The topic \"{topic}\" already has a subskill named \"{topic}\". Rename one of them first.",
                topic = source.topic
            )));
        }

        let head = create!(Subskill {
            user_id: user.id,
            skill_map_id: source.id,
            name: source.topic.as_str(),
            key: key.as_str(),
            notes: source.notes.clone(),
        })
        .await?;
        update!(
            Subskill::query().filter(
                Subskill::skill_map_id.eq(source.id) & Subskill::parent_id.is_null() & Subskill::id.ne(head.id)
            ) {
                parent_id: Some(head.id)
            }
        )
        .await?;
        rewrite_entries(source.id, |entries| {
            for entry in entries.iter_mut() {
                if entry.parent.as_deref().is_none_or(str::is_empty) {
                    entry.parent = Some(source.topic.clone());
                }
            }
            entries.insert(
                0,
                SubskillEntry {
                    name: source.topic.clone(),
                    notes: source.notes.clone(),
                    ..SubskillEntry::default()
                },
            );
        })
        .await?;

        let (_, joined) = move_branch(user, head, to, under, false).await?;
        SkillMap::query().filter(SkillMap::id.eq(source.id)).delete().await?;

        check_room(user).await?;

        Ok(Some(joined))
    })
    .await
}

/// Moves a subskill and its parts, and says how many moved and to which topic. A topic that
/// doesn't exist yet is started, counting toward the learner's topics when `adds_a_topic`.
async fn move_branch(
    user: &User,
    row: Subskill,
    to: &Name,
    under: Option<&Name>,
    adds_a_topic: bool,
) -> laravel::Result<(usize, SkillMap)> {
    let Some(source) = SkillMap::find(row.skill_map_id).await? else {
        return Err(refuse("That subskill's topic is gone."));
    };
    let (source_rows, source_prerequisites) = topic_rows(source.id).await?;
    let branch: HashSet<u64> = shape_of(source_rows.values(), &source_prerequisites)
        .branch(row.id)
        .into_iter()
        .collect();
    let target = find(user, to.as_str()).await?;
    let same = target.as_ref().is_some_and(|target| target.id == source.id);
    let (target_rows, target_prerequisites) = match &target {
        Some(target) if !same => topic_rows(target.id).await?,
        _ => (HashMap::new(), Vec::new()),
    };
    let target_name = target.as_ref().map_or(to.as_str(), |target| target.topic.as_str());

    let under = match under {
        None => None,
        Some(name) => {
            let pool = if same { &source_rows } else { &target_rows };
            let found = pool
                .get(&name_key(name.as_str()))
                .cloned()
                .ok_or_else(|| refuse(format!("the topic \"{target_name}\" has no subskill named \"{name}\".")))?;
            Some(found)
        }
    };

    if same {
        let mut shape = shape_of(source_rows.values(), &source_prerequisites);
        match &under {
            Some(under) => shape.parent.insert(row.id, under.id),
            None => shape.parent.remove(&row.id),
        };
        check_shape(&shape, source_rows.values())?;

        let mut row = row;
        let parent_id = under.as_ref().map(|under| under.id);
        update!(row { parent_id }).await?;
        rewrite_entries(source.id, |entries| {
            if let Some(entry) = entries.iter_mut().find(|entry| name_key(&entry.name) == row.key) {
                entry.parent = under.as_ref().map(|under| under.name.clone());
            }
        })
        .await?;
        settle(source.id).await?;

        return Ok((branch.len(), source));
    }

    let mut moving: Vec<&Subskill> = source_rows.values().filter(|row| branch.contains(&row.id)).collect();
    moving.sort_unstable_by_key(|row| row.id);

    if let Some(clash) = moving.iter().find(|row| target_rows.contains_key(&row.key)) {
        return Err(refuse(format!(
            "the topic \"{target_name}\" already has a subskill named \"{}\".",
            clash.name
        )));
    }
    let total = target_rows.len().saturating_add(moving.len());
    if total > MOST_SUBSKILLS {
        return Err(over(
            Limit::Subskills,
            format!("A topic may have up to {MOST_SUBSKILLS} subskills, and \"{target_name}\" would have {total}."),
        ));
    }

    let (kept, crossing): (Vec<SubskillPrerequisite>, Vec<SubskillPrerequisite>) = source_prerequisites
        .into_iter()
        .partition(|link| branch.contains(&link.subskill_id) == branch.contains(&link.required_id));
    let inside: Vec<SubskillPrerequisite> = kept
        .into_iter()
        .filter(|link| branch.contains(&link.subskill_id))
        .collect();
    let mut shape = shape_of(
        target_rows.values().chain(moving.iter().copied()),
        &[target_prerequisites, inside].concat(),
    );
    match &under {
        Some(under) => shape.parent.insert(row.id, under.id),
        None => shape.parent.remove(&row.id),
    };
    check_shape(&shape, target_rows.values().chain(moving.iter().copied()))?;

    let mut target = match target {
        Some(target) => target,
        None => {
            if adds_a_topic && SkillMap::query().filter(SkillMap::user_id.eq(user.id)).count().await? >= MOST_SKILL_MAPS
            {
                return Err(over(
                    Limit::Topics,
                    format!("A learner may have up to {MOST_SKILL_MAPS} tutoring topics."),
                ));
            }
            create!(SkillMap {
                user_id: user.id,
                topic: to.as_str(),
                deck_id: source.deck_id,
                target_level: source.target_level,
                areas: Json(source.areas.0.clone()),
            })
            .await?
        }
    };
    if target.deck_id.is_none() && source.deck_id.is_some() {
        let deck_id = source.deck_id;
        update!(target { deck_id }).await?;
    }

    let crossing_ids: Vec<u64> = crossing.iter().map(|link| link.id).collect();
    if !crossing_ids.is_empty() {
        SubskillPrerequisite::query()
            .filter(SubskillPrerequisite::id.is_in(crossing_ids))
            .delete()
            .await?;
    }
    // Only the branch's own top has a parent outside it: cut it loose, move every row together so
    // the parents inside the branch stay valid, then hang it where it goes.
    let ids: Vec<u64> = moving.iter().map(|row| row.id).collect();
    let mut top = row;
    update!(top { parent_id: None::<u64> }).await?;
    update!(Subskill::query().filter(Subskill::id.is_in(ids)) { skill_map_id: target.id }).await?;
    let parent_id = under.as_ref().map(|under| under.id);
    if parent_id.is_some() {
        update!(Subskill::query().filter(Subskill::id.eq(top.id)) { parent_id }).await?;
    }

    let names: HashSet<String> = moving.iter().map(|row| row.key.clone()).collect();
    let mut carried = Vec::new();
    rewrite_entries(source.id, |entries| {
        let (going, staying): (Vec<_>, Vec<_>) = std::mem::take(entries)
            .into_iter()
            .partition(|entry| names.contains(&name_key(&entry.name)));
        *entries = staying;
        carried = going;
        drop_requirements(entries, |name| !names.contains(name));
    })
    .await?;
    for row in &moving {
        if !carried.iter().any(|entry| name_key(&entry.name) == row.key) {
            carried.push(SubskillEntry {
                name: row.name.clone(),
                ..SubskillEntry::default()
            });
        }
    }
    drop_requirements(&mut carried, |name| names.contains(name));
    for entry in &mut carried {
        if name_key(&entry.name) == top.key {
            entry.parent = under.as_ref().map(|under| under.name.clone());
        }
    }
    rewrite_entries(target.id, |entries| entries.extend(carried)).await?;

    settle(source.id).await?;
    settle(target.id).await?;

    Ok((moving.len(), target))
}

/// Keeps only the prerequisites whose name key `keep` takes.
fn drop_requirements(entries: &mut [SubskillEntry], keep: impl Fn(&str) -> bool) {
    for entry in entries.iter_mut() {
        if let Some(required) = &mut entry.requires {
            required.retain(|name| keep(&name_key(name)));
        }
        if entry.requires.as_ref().is_some_and(Vec::is_empty) {
            entry.requires = None;
        }
    }
}

/// Rolls a topic's levels up again after its tree changed, and keeps its saved levels in step.
async fn settle(skill_map_id: u64) -> laravel::Result<()> {
    let (mut rows, prerequisites) = topic_rows(skill_map_id).await?;
    roll_up(&shape_of(rows.values(), &prerequisites), &mut rows).await?;

    rewrite_entries(skill_map_id, |entries| {
        for entry in entries.iter_mut() {
            if let Some(level) = rows.get(&name_key(&entry.name)).map(|row| row.level) {
                entry.level = u8::try_from(level).unwrap_or_default();
            }
        }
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
