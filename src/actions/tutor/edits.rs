//! Renaming, moving and deleting a learner's topics and subskills. Cards made for them stay in
//! their decks; a deleted subskill's cards are only unlinked from it.

use std::collections::{HashMap, HashSet};

use laravel::db::{self, Json};
use laravel::model::{create, update};
use serde::Serialize;

use super::{
    MOST_CONCEPTS_PER_SUBSKILL, MOST_REQUIRED, MOST_SKILL_MAPS, MOST_SUBSKILLS, check_room, check_shape, find, links,
    roll_up, shape_of,
};
use crate::actions::cards::LONGEST_TEXT;
use crate::actions::decks;
use crate::actions::refusals::{Limit, over, refuse};
use crate::models::{Card, SkillMap, Subskill, SubskillEntry, SubskillPrerequisite, User, name_key};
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

/// What to change about a subskill besides its name, level and place. What is left out stays.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct SubskillEdit {
    pub notes: Option<String>,
    /// The general ideas it builds on, the main one first, in place of the ones it has.
    pub concepts: Option<Vec<Name>>,
    /// The subskills of its topic to learn first, in place of the ones it has.
    pub requires: Option<Vec<u64>>,
    /// The subskills of the learner's other topics to learn first, in place of the ones it has.
    pub requires_elsewhere: Option<Vec<u64>>,
}

/// Changes one of the learner's subskills' notes, concepts or prerequisites. Its level, history,
/// parts and cards stay. Returns `None` for a subskill that isn't theirs.
pub async fn edit_subskill(user: &User, subskill_id: u64, edit: &SubskillEdit) -> laravel::Result<Option<Subskill>> {
    db::transaction(async |_| {
        counts::hold(user.id).await?;

        let Some(mut row) = owned_subskill(user, subskill_id).await? else {
            return Ok(None);
        };

        if let Some(notes) = &edit.notes {
            if notes.chars().count() > LONGEST_TEXT {
                return Err(refuse(format!("Notes may be up to {LONGEST_TEXT} characters.")));
            }
            update!(row { notes: notes.as_str() }).await?;
        }
        if let Some(concepts) = &edit.concepts {
            if concepts.len() > MOST_CONCEPTS_PER_SUBSKILL {
                return Err(refuse(format!(
                    "A subskill may have up to {MOST_CONCEPTS_PER_SUBSKILL} concepts."
                )));
            }
            let names: Vec<String> = concepts.iter().map(|name| name.as_str().to_owned()).collect();
            let concept_id = links::set_concepts(user, row.id, &names).await?;

            update!(row { concept_id }).await?;
        }
        for (required, elsewhere) in [(&edit.requires, false), (&edit.requires_elsewhere, true)] {
            let Some(required) = required else { continue };
            let required = prerequisites_for(user, &row, required, elsewhere).await?;

            links::replace_required(user, &row, &required, elsewhere).await?;
        }

        let (rows, prerequisites) = topic_rows(row.skill_map_id).await?;
        check_shape(&shape_of(rows.values(), &prerequisites), rows.values())?;
        links::check_order(user, row.skill_map_id).await?;

        let required: Vec<String> = prerequisites
            .iter()
            .filter(|link| link.subskill_id == row.id)
            .filter_map(|link| rows.values().find(|other| other.id == link.required_id))
            .map(|other| other.name.clone())
            .collect();
        rewrite_entries(row.skill_map_id, |entries| {
            let Some(entry) = entries.iter_mut().find(|entry| name_key(&entry.name) == row.key) else {
                return;
            };
            if edit.notes.is_some() {
                entry.notes = edit.notes.clone();
            }
            if let Some(concepts) = &edit.concepts {
                entry.concept = concepts.first().map(|name| name.as_str().to_owned());
                entry.concepts =
                    (concepts.len() > 1).then(|| concepts.iter().map(|name| name.as_str().to_owned()).collect());
            }
            if edit.requires.is_some() {
                entry.requires = (!required.is_empty()).then_some(required);
            }
        })
        .await?;

        check_room(user).await?;

        Ok(Some(row))
    })
    .await
}

/// The learner's subskills among `ids`, once each, that `row` may need first on this side: in
/// its own topic, or with `elsewhere` in their other topics.
async fn prerequisites_for(user: &User, row: &Subskill, ids: &[u64], elsewhere: bool) -> laravel::Result<Vec<u64>> {
    let mut wanted: Vec<u64> = Vec::new();
    for id in ids {
        if !wanted.contains(id) {
            wanted.push(*id);
        }
    }
    if wanted.len() > MOST_REQUIRED {
        return Err(refuse(format!(
            "A subskill may need up to {MOST_REQUIRED} others of its topic first, and {MOST_REQUIRED} of other topics."
        )));
    }

    let found: HashMap<u64, Subskill> = Subskill::query()
        .filter(Subskill::user_id.eq(user.id) & Subskill::id.is_in(wanted.clone()))
        .get()
        .await?
        .into_iter()
        .map(|other| (other.id, other))
        .collect();

    for id in &wanted {
        let Some(other) = found.get(id) else {
            return Err(refuse(format!("The learner has no subskill {id}.")));
        };
        if other.id == row.id {
            return Err(refuse(format!("\"{}\" can't need itself first.", row.name)));
        }
        if (other.skill_map_id != row.skill_map_id) != elsewhere {
            return Err(refuse(if elsewhere {
                format!(
                    "\"{}\" is in the same topic as \"{}\". Name it in `requires`.",
                    other.name, row.name
                )
            } else {
                format!(
                    "\"{}\" is in another topic than \"{}\". Name it in `requires_elsewhere`.",
                    other.name, row.name
                )
            }));
        }
    }

    Ok(wanted)
}

/// What a move took with it.
#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct Moved {
    /// The topic the subskills are in now.
    pub topic: String,
    /// The subskill that was moved, or the one made for a topic that was.
    pub subskill: String,
    /// Subskills moved, counting the parts that went along.
    pub subskills: usize,
    /// Cards that went to the deck of the topic they joined.
    pub cards: usize,
    /// Whether the deck of a topic that was moved whole was emptied into that deck and deleted.
    pub deck_merged: bool,
    /// The notes of a topic that was moved whole, now the notes of the subskill of its name. They
    /// were written about the topic as it stood, so they may need rewriting.
    pub carried_notes: Option<String>,
}

/// Moves one of the learner's subskills, with its parts, under `under` in the topic named `to`,
/// or to that topic's top level. A topic of that name is started when there is none, with this
/// topic's areas, target level and deck. Levels, history, kept answers and prerequisites move
/// with it, also the prerequisites that then cross topics, its cards go from this topic's deck to that topic's, and the subskills above where it
/// was and where it goes take their levels from their parts again. Returns `None` for a subskill
/// that isn't theirs.
pub async fn move_subskill(
    user: &User,
    subskill_id: u64,
    to: &Name,
    under: Option<&Name>,
) -> laravel::Result<Option<Moved>> {
    db::transaction(async |_| {
        counts::hold(user.id).await?;

        let Some(row) = owned_subskill(user, subskill_id).await? else {
            return Ok(None);
        };
        let moved = move_branch(user, row, to, under, false).await?;

        check_room(user).await?;

        Ok(Some(moved))
    })
    .await
}

/// Moves one of the learner's topics into the topic named `to`, as a subskill of its name under
/// `under` or at the top, holding all of the topic's subskills. Its notes become that subskill's
/// notes. A topic of that name is started when there is none, with this topic's areas, target
/// level and deck. Levels, history, kept answers and prerequisites move with it. When the topic
/// it joins has a deck of its own, this topic's deck is emptied into it and deleted, unless
/// another topic uses that deck too, and then only the subskills' cards go. Returns `None` for a
/// topic that isn't theirs.
pub async fn move_topic(
    user: &User,
    skill_map_id: u64,
    to: &Name,
    under: Option<&Name>,
) -> laravel::Result<Option<Moved>> {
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

        let moved = move_branch(user, head, to, under, true).await?;
        SkillMap::query().filter(SkillMap::id.eq(source.id)).delete().await?;

        check_room(user).await?;

        Ok(Some(Moved {
            carried_notes: source.notes.filter(|notes| !notes.trim().is_empty()),
            ..moved
        }))
    })
    .await
}

/// Moves a subskill and its parts. A topic that doesn't exist yet is started, counting toward the
/// learner's topics unless the subskill is the `whole` of a topic that is about to go.
async fn move_branch(
    user: &User,
    row: Subskill,
    to: &Name,
    under: Option<&Name>,
    whole: bool,
) -> laravel::Result<Moved> {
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
        links::check_order(user, source.id).await?;

        return Ok(Moved {
            topic: source.topic,
            subskill: row.name,
            subskills: branch.len(),
            cards: 0,
            deck_merged: false,
            carried_notes: None,
        });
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

    // Every prerequisite stays. One between a subskill that goes and one that stays now crosses
    // topics, and one that crossed to the topic it joins is inside that topic from here on.
    let mut shape = shape_of(
        target_rows.values().chain(moving.iter().copied()),
        &[target_prerequisites, source_prerequisites].concat(),
    );
    match &under {
        Some(under) => shape.parent.insert(row.id, under.id),
        None => shape.parent.remove(&row.id),
    };
    check_shape(&shape, target_rows.values().chain(moving.iter().copied()))?;

    let mut target = match target {
        Some(target) => target,
        None => {
            if !whole && SkillMap::query().filter(SkillMap::user_id.eq(user.id)).count().await? >= MOST_SKILL_MAPS {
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

    // Only the branch's own top has a parent outside it: cut it loose, move every row together so
    // the parents inside the branch stay valid, then hang it where it goes.
    let ids: Vec<u64> = moving.iter().map(|row| row.id).collect();
    let mut top = row;
    update!(top { parent_id: None::<u64> }).await?;
    update!(Subskill::query().filter(Subskill::id.is_in(ids.clone())) { skill_map_id: target.id }).await?;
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
    links::check_order(user, target.id).await?;

    let (cards, deck_merged) = bring_cards(user, &source, &target, &ids, whole).await?;

    Ok(Moved {
        topic: target.topic,
        subskill: top.name,
        subskills: moving.len(),
        cards,
        deck_merged,
        carried_notes: None,
    })
}

/// Puts the cards of subskills that moved from `source` to `target` in the deck of the topic they
/// joined, when the two topics have decks of their own. A topic that moved `whole` gives up its
/// deck with every card in it, unless another topic uses that deck. Returns how many cards changed
/// deck and whether the deck went.
async fn bring_cards(
    user: &User,
    source: &SkillMap,
    target: &SkillMap,
    subskill_ids: &[u64],
    whole: bool,
) -> laravel::Result<(usize, bool)> {
    let (Some(from), Some(into)) = (source.deck_id, target.deck_id) else {
        return Ok((0, false));
    };
    if from == into {
        return Ok((0, false));
    }

    let shared = SkillMap::query()
        .filter(SkillMap::user_id.eq(user.id) & SkillMap::deck_id.eq(from) & SkillMap::id.ne(source.id))
        .count()
        .await?
        > 0;
    let merges = whole && !shared;
    let cards = || {
        let in_deck = Card::query().filter(Card::user_id.eq(user.id) & Card::deck_id.eq(from));

        if merges {
            in_deck
        } else {
            in_deck.filter(Card::subskill_id.is_in(subskill_ids.to_vec()))
        }
    };
    let moved = usize::try_from(cards().count().await?).unwrap_or(usize::MAX);

    if moved > 0 {
        update!(cards() { deck_id: into }).await?;
    }
    if merges {
        decks::delete(user, from).await?;
    }

    Ok((moved, merges))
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
