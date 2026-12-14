//! Renaming, moving and deleting a learner's topics and subskills over MCP, by name.

use laravel::db;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::actions::refusals::{Refusal, refuse};
use crate::actions::revisions::MOST_CHANGES;
use crate::actions::tutor;
use crate::models::{SkillMap, Subskill, User, name_key};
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
    /// Moves a subskill with its parts, or with no `subskill` the whole topic as a subskill of its
    /// name, under `under` in `to_topic` or to its top level. `to_topic` may be the same topic, or
    /// a new one, which starts with this topic's areas and deck. Levels, history, answers and
    /// cards move with it; prerequisites between topics are dropped.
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct RevisedTopics {
    pub topics_renamed: usize,
    pub topics_deleted: usize,
    pub subskills_renamed: usize,
    /// Counting the parts that went with them.
    pub subskills_deleted: usize,
    pub topics_moved: usize,
    /// Counting the parts that went with them.
    pub subskills_moved: usize,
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

fn name(text: &str) -> Result<Name, String> {
    Name::new(text).map_err(|_| format!("name each topic and subskill in 1 to {} characters", Name::LONGEST))
}

/// Makes every change, in order, or none of them: the first change that can't be made refuses the
/// whole call.
pub(crate) async fn apply(user: &User, changes: Vec<TopicChange>) -> laravel::Result<RevisedTopics> {
    check(&changes).map_err(refuse)?;

    db::transaction(async |_| {
        let mut revised = RevisedTopics::default();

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
                    revised.subskills_renamed = revised.subskills_renamed.saturating_add(1);
                }
                TopicChange::DeleteSubskill { topic, subskill } => {
                    let row = existing_subskill(user, &topic, &subskill).await?.map_err(at)?;
                    let deleted = tutor::delete_subskill(user, row.id).await?.unwrap_or_default();
                    revised.subskills_deleted = revised.subskills_deleted.saturating_add(deleted);
                }
                TopicChange::Move {
                    topic,
                    subskill,
                    to_topic,
                    under,
                } => {
                    let to = name(&to_topic).map_err(at)?;
                    let under = under.as_deref().map(name).transpose().map_err(at)?;
                    match subskill {
                        Some(subskill) => {
                            let row = existing_subskill(user, &topic, &subskill).await?.map_err(at)?;
                            let moved = tutor::move_subskill(user, row.id, &to, under.as_ref())
                                .await
                                .map_err(named)?
                                .unwrap_or_default();
                            revised.subskills_moved = revised.subskills_moved.saturating_add(moved);
                        }
                        None => {
                            let skill_map = existing(user, &topic).await?.map_err(at)?;
                            tutor::move_topic(user, skill_map.id, &to, under.as_ref())
                                .await
                                .map_err(named)?;
                            revised.topics_moved = revised.topics_moved.saturating_add(1);
                        }
                    }
                }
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
