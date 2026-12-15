//! Renaming, moving and deleting a learner's topics and subskills over MCP, by name.

use laravel::db;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::actions::refusals::{Refusal, refuse};
use crate::actions::revisions::MOST_CHANGES;
use crate::actions::tutor::{self, SubskillEdit};
use crate::models::{Elsewhere, SkillMap, Subskill, User, name_key};
use crate::support::names::Name;

/// One change to the learner's topics.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum TopicChange {
    /// Renames a topic. Its subskills, history and deck stay.
    RenameTopic { topic: String, name: String },
    /// Deletes a topic with its subskills and their history. Its cards stay in their deck. Ask
    /// the learner first.
    DeleteTopic { topic: String },
    /// Renames a subskill of a topic. Its level, history, parts and cards stay.
    RenameSubskill {
        topic: String,
        subskill: String,
        name: String,
    },
    /// Deletes a subskill with its parts and their history. Its cards stay, unlinked. Ask the
    /// learner first.
    DeleteSubskill { topic: String, subskill: String },
    /// Changes a subskill's notes, concepts or prerequisites, leaving its level and place. What is
    /// left out stays, and an empty list or empty notes removes what was there.
    EditSubskill {
        topic: String,
        subskill: String,
        #[serde(default)]
        notes: Option<String>,
        /// Every general idea it builds on, the main one first. Replaces the saved list.
        #[serde(default)]
        concepts: Option<Vec<String>>,
        /// Subskills of its topic to learn first. Replaces the saved list.
        #[serde(default)]
        requires: Option<Vec<String>>,
        /// Subskills of other topics to learn first. Replaces the saved list.
        #[serde(default)]
        requires_elsewhere: Option<Vec<Elsewhere>>,
    },
    /// Moves a subskill with its parts, or with no `subskill` the whole topic as a subskill of its
    /// name, under `under` in `to_topic` or to its top level. `to_topic` may be the same topic, or
    /// a new one, which starts with this topic's areas and deck. Levels, history, answers and
    /// prerequisites move with it, and its cards go to the deck of the topic it joins.
    Move {
        topic: String,
        #[serde(default)]
        subskill: Option<String>,
        to_topic: String,
        #[serde(default)]
        under: Option<String>,
    },
}

/// How many topics and subskills the changes touched.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct RevisedTopics {
    pub topics_renamed: usize,
    pub topics_deleted: usize,
    pub subskills_renamed: usize,
    pub subskills_edited: usize,
    /// Counting the parts that went with them.
    pub subskills_deleted: usize,
    pub topics_moved: usize,
    /// Counting the parts that went with them.
    pub subskills_moved: usize,
    /// Cards that went to the deck of the topic their subskill joined.
    pub cards_moved: usize,
    /// Decks of topics moved whole that were emptied into the deck of the topic they joined.
    pub decks_merged: usize,
    /// Notes of topics moved whole, now on the subskill of the topic's name. They were written
    /// about the topic as it stood: rewrite the ones that no longer hold.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub carried_notes: Vec<CarriedNotes>,
    /// The topics the changes touched that are still there, by the names they have now.
    pub topics: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct CarriedNotes {
    pub topic: String,
    pub subskill: String,
    pub notes: String,
}

/// Says what is wrong with the first change that can't be made, before anything is read.
pub(crate) fn check(changes: &[TopicChange]) -> Result<(), String> {
    if changes.is_empty() || changes.len() > MOST_CHANGES {
        return Err(format!("Send between 1 and {MOST_CHANGES} changes."));
    }

    for (number, change) in (1..).zip(changes) {
        let problem = match change {
            TopicChange::RenameTopic { topic, name: new } => name(topic).and(name(new)).err(),
            TopicChange::DeleteTopic { topic } => name(topic).err(),
            TopicChange::RenameSubskill {
                topic,
                subskill,
                name: new,
            } => name(topic).and(name(subskill)).and(name(new)).err(),
            TopicChange::DeleteSubskill { topic, subskill } => name(topic).and(name(subskill)).err(),
            TopicChange::EditSubskill {
                notes: None,
                concepts: None,
                requires: None,
                requires_elsewhere: None,
                ..
            } => Some("give the subskill new notes, concepts or prerequisites".to_owned()),
            TopicChange::EditSubskill {
                topic,
                subskill,
                concepts,
                requires,
                requires_elsewhere,
                ..
            } => name(topic)
                .and(name(subskill))
                .map(drop)
                .and(names(concepts.iter().flatten()))
                .and(names(requires.iter().flatten()))
                .and(names(
                    requires_elsewhere
                        .iter()
                        .flatten()
                        .flat_map(|other| [&other.topic, &other.subskill]),
                ))
                .err(),
            TopicChange::Move {
                topic,
                subskill,
                to_topic,
                under,
            } => name(topic)
                .and(subskill.as_deref().map_or(Ok(()), |subskill| name(subskill).map(drop)))
                .and(name(to_topic))
                .and(under.as_deref().map_or(Ok(()), |under| name(under).map(drop)))
                .err(),
        };
        if let Some(problem) = problem {
            return Err(format!("Change {number} must {problem}."));
        }
    }

    Ok(())
}

fn names<'a>(mut texts: impl Iterator<Item = &'a String>) -> Result<(), String> {
    texts.try_for_each(|text| name(text).map(drop))
}

fn name(text: &str) -> Result<Name, String> {
    Name::new(text).map_err(|_| format!("name each topic and subskill in 1 to {} characters", Name::LONGEST))
}

/// Makes every change, in order, or none of them: the first change that can't be made refuses the
/// whole call.
pub(crate) async fn apply(user: &User, changes: Vec<TopicChange>) -> laravel::Result<RevisedTopics> {
    check(&changes).map_err(refuse)?;

    db::transaction(async |_| {
        let mut revised = RevisedTopics::default();
        let mut touched: Vec<u64> = Vec::new();

        for (number, change) in (1u32..).zip(changes) {
            let at = |message: String| refuse(format!("Change {number}: {message}"));
            let named = |error: laravel::Error| match Refusal::of(&error) {
                Some(_) => at(error.to_string()),
                None => error,
            };

            match change {
                TopicChange::RenameTopic { topic, name: new } => {
                    let skill_map = existing(user, &topic).await?.map_err(at)?;
                    tutor::rename(user, skill_map.id, &name(&new).map_err(at)?)
                        .await
                        .map_err(named)?;
                    touched.push(skill_map.id);
                    revised.topics_renamed = revised.topics_renamed.saturating_add(1);
                }
                TopicChange::DeleteTopic { topic } => {
                    let skill_map = existing(user, &topic).await?.map_err(at)?;
                    tutor::delete(user, skill_map.id).await?;
                    revised.topics_deleted = revised.topics_deleted.saturating_add(1);
                }
                TopicChange::RenameSubskill {
                    topic,
                    subskill,
                    name: new,
                } => {
                    let row = existing_subskill(user, &topic, &subskill).await?.map_err(at)?;
                    tutor::rename_subskill(user, row.id, &name(&new).map_err(at)?)
                        .await
                        .map_err(named)?;
                    touched.push(row.skill_map_id);
                    revised.subskills_renamed = revised.subskills_renamed.saturating_add(1);
                }
                TopicChange::DeleteSubskill { topic, subskill } => {
                    let row = existing_subskill(user, &topic, &subskill).await?.map_err(at)?;
                    let deleted = tutor::delete_subskill(user, row.id).await?.unwrap_or_default();
                    touched.push(row.skill_map_id);
                    revised.subskills_deleted = revised.subskills_deleted.saturating_add(deleted);
                }
                TopicChange::EditSubskill {
                    topic,
                    subskill,
                    notes,
                    concepts,
                    requires,
                    requires_elsewhere,
                } => {
                    let row = existing_subskill(user, &topic, &subskill).await?.map_err(at)?;
                    let concepts = match concepts {
                        Some(concepts) => {
                            let concepts: Result<Vec<Name>, String> =
                                concepts.iter().map(|concept| name(concept)).collect();
                            Some(concepts.map_err(at)?)
                        }
                        None => None,
                    };
                    let requires = match requires {
                        Some(required) => {
                            let mut ids = Vec::new();
                            for other in &required {
                                ids.push(existing_subskill(user, &topic, other).await?.map_err(at)?.id);
                            }
                            Some(ids)
                        }
                        None => None,
                    };
                    let requires_elsewhere = match requires_elsewhere {
                        Some(required) => {
                            let mut ids = Vec::new();
                            for other in &required {
                                let found = existing_subskill(user, &other.topic, &other.subskill).await?;
                                ids.push(found.map_err(at)?.id);
                            }
                            Some(ids)
                        }
                        None => None,
                    };
                    let edit = SubskillEdit {
                        notes,
                        concepts,
                        requires,
                        requires_elsewhere,
                    };

                    tutor::edit_subskill(user, row.id, &edit).await.map_err(named)?;
                    touched.push(row.skill_map_id);
                    revised.subskills_edited = revised.subskills_edited.saturating_add(1);
                }
                TopicChange::Move {
                    topic,
                    subskill,
                    to_topic,
                    under,
                } => {
                    let to = name(&to_topic).map_err(at)?;
                    let under = under.as_deref().map(name).transpose().map_err(at)?;
                    touched.extend(tutor::find(user, &topic).await?.map(|source| source.id));
                    let moved = match subskill {
                        Some(subskill) => {
                            let row = existing_subskill(user, &topic, &subskill).await?.map_err(at)?;
                            let moved = tutor::move_subskill(user, row.id, &to, under.as_ref())
                                .await
                                .map_err(named)?;
                            revised.subskills_moved = revised
                                .subskills_moved
                                .saturating_add(moved.as_ref().map_or(0, |moved| moved.subskills));
                            moved
                        }
                        None => {
                            let skill_map = existing(user, &topic).await?.map_err(at)?;
                            let moved = tutor::move_topic(user, skill_map.id, &to, under.as_ref())
                                .await
                                .map_err(named)?;
                            revised.topics_moved = revised.topics_moved.saturating_add(1);
                            moved
                        }
                    };
                    touched.extend(tutor::find(user, to.as_str()).await?.map(|joined| joined.id));
                    if let Some(moved) = moved {
                        revised.cards_moved = revised.cards_moved.saturating_add(moved.cards);
                        revised.decks_merged = revised.decks_merged.saturating_add(usize::from(moved.deck_merged));
                        if let Some(notes) = moved.carried_notes {
                            revised.carried_notes.push(CarriedNotes {
                                topic: moved.topic,
                                subskill: moved.subskill,
                                notes,
                            });
                        }
                    }
                }
            }
        }

        for (index, skill_map_id) in touched.iter().enumerate() {
            if touched.iter().position(|other| other == skill_map_id) == Some(index)
                && let Some(skill_map) = SkillMap::find(*skill_map_id).await?
            {
                revised.topics.push(skill_map.topic);
            }
        }

        Ok(revised)
    })
    .await
}

async fn existing(user: &User, topic: &str) -> laravel::Result<Result<SkillMap, String>> {
    Ok(tutor::find(user, topic)
        .await?
        .ok_or_else(|| format!("the learner has no topic named \"{}\".", topic.trim())))
}

async fn existing_subskill(user: &User, topic: &str, subskill: &str) -> laravel::Result<Result<Subskill, String>> {
    let skill_map = match existing(user, topic).await? {
        Ok(skill_map) => skill_map,
        Err(problem) => return Ok(Err(problem)),
    };
    let key = name_key(subskill);

    Ok(
        Subskill::first_where(Subskill::skill_map_id.eq(skill_map.id) & Subskill::key.eq(key.as_str()))
            .await?
            .ok_or_else(|| {
                format!(
                    "the topic \"{}\" has no subskill named \"{}\".",
                    skill_map.topic,
                    subskill.trim()
                )
            }),
    )
}
