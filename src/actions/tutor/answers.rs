//! What a learner answered in a session, kept with its subskill once they choose to keep answers.

use std::collections::HashMap;

use laravel::db;
use laravel::model::{create, update};
use laravel::time::Timestamp;
use serde::Serialize;

use crate::models::{AnswerResult, LearnerChoice, SkillMap, Subskill, SubskillAnswer, SubskillEntry, User, name_key};

pub const LONGEST_QUESTION: usize = 500;
pub const LONGEST_ANSWER: usize = 1_000;
pub const MOST_ANSWERS_PER_SAVE: usize = 20;
pub const MOST_ANSWERS_KEPT: usize = 50;
const ANSWERS_SHOWN: i64 = 10;

/// Whether a learner's answers are kept. `Ask` until they have chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum AnswerKeeping {
    #[default]
    Ask,
    On,
    Off,
}

/// The answers kept for a subskill. The counts of a subskill with parts include its parts'.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct AnswerSummary {
    pub right: i64,
    pub partly: i64,
    pub wrong: i64,
    /// The subskill's own latest answers, oldest first.
    pub recent: Vec<AnswerView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct AnswerView {
    pub question: String,
    pub answer: String,
    pub result: AnswerResult,
    pub at: Timestamp,
}

impl AnswerSummary {
    pub(super) fn counting(mut self, other: &AnswerSummary) -> AnswerSummary {
        self.right = self.right.saturating_add(other.right);
        self.partly = self.partly.saturating_add(other.partly);
        self.wrong = self.wrong.saturating_add(other.wrong);
        self
    }
}

pub(super) fn problem(subskills: &[SubskillEntry]) -> Option<String> {
    let answers = || subskills.iter().flat_map(|subskill| &subskill.answers);

    if subskills
        .iter()
        .any(|subskill| subskill.answers.len() > MOST_ANSWERS_PER_SAVE)
    {
        return Some(format!(
            "Send up to {MOST_ANSWERS_PER_SAVE} answers for a subskill at a time."
        ));
    }
    if answers().any(|answer| answer.question.trim().is_empty()) {
        return Some("Every answer needs the question it answers.".to_owned());
    }
    if answers().any(|answer| {
        answer.question.trim().chars().count() > LONGEST_QUESTION
            || answer.answer.trim().chars().count() > LONGEST_ANSWER
    }) {
        return Some(format!(
            "A question may be up to {LONGEST_QUESTION} characters and its answer up to {LONGEST_ANSWER}. Shorten \
them to what matters."
        ));
    }

    None
}

pub async fn keeping(user: &User) -> laravel::Result<AnswerKeeping> {
    let choice = LearnerChoice::query()
        .filter(LearnerChoice::user_id.eq(user.id))
        .first()
        .await?;

    Ok(match choice.and_then(|choice| choice.keeps_answers) {
        None => AnswerKeeping::Ask,
        Some(true) => AnswerKeeping::On,
        Some(false) => AnswerKeeping::Off,
    })
}

/// Records the learner's choice of whether their answers are kept. Choosing not to keep them
/// removes the ones kept so far, on every topic.
pub async fn choose(user: &User, keep: bool) -> laravel::Result<AnswerKeeping> {
    let mut choice =
        LearnerChoice::first_or_create(LearnerChoice::user_id.eq(user.id), create!(LearnerChoice { .. })).await?;

    update!(choice { keeps_answers: keep }).await?;

    if keep {
        return Ok(AnswerKeeping::On);
    }

    let user_id = user.id;
    db::query!("DELETE FROM subskill_answers WHERE user_id = {user_id}")
        .delete()
        .await?;

    Ok(AnswerKeeping::Off)
}

/// Keeps the answers a save sent, and of each subskill only the latest. Returns how many were
/// kept on each subskill.
pub(super) async fn keep(
    user: &User,
    skill_map: &SkillMap,
    rows: &HashMap<String, Subskill>,
    reported: &[SubskillEntry],
) -> laravel::Result<HashMap<u64, usize>> {
    let mut kept: HashMap<u64, usize> = HashMap::new();

    for entry in reported {
        let Some(row) = rows.get(&name_key(&entry.name)) else {
            continue;
        };

        for answer in &entry.answers {
            create!(SubskillAnswer {
                user_id: user.id,
                skill_map_id: skill_map.id,
                subskill_id: row.id,
                question: answer.question.trim(),
                answer: answer.answer.trim(),
                result: answer.result,
                created_at: laravel::now().timestamp(),
            })
            .await?;

            let count = kept.entry(row.id).or_default();
            *count = count.saturating_add(1);
        }

        if !entry.answers.is_empty() {
            drop_old(row.id).await?;
        }
    }

    Ok(kept)
}

async fn drop_old(subskill_id: u64) -> laravel::Result<()> {
    let kept = MOST_ANSWERS_KEPT as u64;

    db::query!(
        "DELETE FROM subskill_answers
         WHERE subskill_id = {subskill_id}
           AND id <= (SELECT id FROM subskill_answers WHERE subskill_id = {subskill_id}
                      ORDER BY id DESC OFFSET {kept} LIMIT 1)"
    )
    .delete()
    .await?;

    Ok(())
}

#[derive(db::FromRow)]
struct CountRow {
    subskill_id: i64,
    right: i64,
    partly: i64,
    wrong: i64,
}

#[derive(db::FromRow)]
struct AnswerRow {
    subskill_id: i64,
    question: String,
    answer: String,
    result: AnswerResult,
    created_at: Timestamp,
}

/// Each subskill's own answers on a topic: how many went each way, and the latest.
pub(super) async fn of_topic(skill_map_id: u64) -> laravel::Result<HashMap<u64, AnswerSummary>> {
    let (right, partly, wrong) = (AnswerResult::Right, AnswerResult::Partly, AnswerResult::Wrong);
    let counts = db::query!(
        "SELECT subskill_id,
                COUNT(*) FILTER (WHERE result = {right}) AS \"right\",
                COUNT(*) FILTER (WHERE result = {partly}) AS partly,
                COUNT(*) FILTER (WHERE result = {wrong}) AS wrong
         FROM subskill_answers
         WHERE skill_map_id = {skill_map_id}
         GROUP BY subskill_id"
    )
    .select_as::<CountRow>()
    .await?;
    let mut answers: HashMap<u64, AnswerSummary> = counts
        .into_iter()
        .map(|row| {
            (
                row.subskill_id.unsigned_abs(),
                AnswerSummary {
                    right: row.right,
                    partly: row.partly,
                    wrong: row.wrong,
                    recent: Vec::new(),
                },
            )
        })
        .collect();

    if answers.is_empty() {
        return Ok(answers);
    }

    let shown = ANSWERS_SHOWN;
    let recent = db::query!(
        "SELECT subskill_id, question, answer, result, created_at FROM (
             SELECT subskill_id, question, answer, result, created_at, id,
                    row_number() OVER (PARTITION BY subskill_id ORDER BY id DESC) AS recency
             FROM subskill_answers
             WHERE skill_map_id = {skill_map_id}
         ) AS answers
         WHERE recency <= {shown}
         ORDER BY id"
    )
    .select_as::<AnswerRow>()
    .await?;

    for row in recent {
        answers
            .entry(row.subskill_id.unsigned_abs())
            .or_default()
            .recent
            .push(AnswerView {
                question: row.question,
                answer: row.answer,
                result: row.result,
                at: row.created_at,
            });
    }

    Ok(answers)
}
