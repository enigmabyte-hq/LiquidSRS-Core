//! What an assistant or a page needs to review a learner's cards: what made them, which ones look
//! worth a second look, and what changed in Core since they were made.

use std::cmp::Ordering;

use laravel::db;
use laravel::time::Timestamp;
use serde::Serialize;

use crate::actions::origins::CORE_VERSION;
use crate::models::{CardKind, Deck, User};
use crate::support::cloze;

pub const MOST_CARDS_PER_PAGE: u64 = 100;
/// How many of each kind of finding are listed.
pub const MOST_FINDINGS: usize = 20;
/// Forgotten this many times, a card is a leech.
pub const LEECH_LAPSES: i32 = 8;
/// A side longer than this is hard to recall in one go.
pub const LONG_SIDE: usize = 300;

const GUIDE: &str = include_str!("../../UPGRADING.md");

/// Which model made an item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MadeBy {
    /// The full model id, as an assistant reported it.
    Model(String),
    /// No model was reported: a page, an import, or an item older than stamps.
    Unknown,
}

impl MadeBy {
    /// `text` as a filter: empty or `unknown` for items with no model, else that model id.
    pub fn parse(text: &str) -> Self {
        let model = text.trim().to_ascii_lowercase();

        if model.is_empty() || model == "unknown" {
            Self::Unknown
        } else {
            Self::Model(model)
        }
    }
}

/// Which of a learner's cards to look at.
#[derive(Clone, Copy, Debug, Default)]
pub struct Filter<'a> {
    pub deck: Option<&'a Deck>,
    pub made_by: Option<&'a MadeBy>,
}

/// What saved an item: the Core version and commit, and the model and client an assistant
/// reported. Empty text means unknown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Stamp {
    pub core_version: String,
    pub core_commit: String,
    pub model: String,
    pub client: String,
}

/// How many cards of a deck one stamp made. `made` is empty for cards older than stamps.
#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct OriginCount {
    pub deck_id: u64,
    pub deck: String,
    pub made: Option<Stamp>,
    pub cards: u64,
}

#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct ReviewCard {
    pub id: u64,
    pub deck_id: u64,
    pub deck: String,
    pub kind: CardKind,
    pub question: String,
    pub answer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subskill_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<i16>,
    pub reps: i32,
    pub lapses: i32,
    /// Days the card is expected to stay remembered, once it has been reviewed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stability_days: Option<f64>,
    pub made: Option<Stamp>,
    /// The latest review of the card's wording, whether or not it changed the card.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewed: Option<Stamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<Timestamp>,
}

/// Cards that look worth a second look, by id.
#[derive(Clone, Debug, Default, Serialize)]
#[non_exhaustive]
pub struct Findings {
    /// Groups of cards of one kind with the same front, in any of the learner's decks.
    pub duplicates: Vec<Vec<u64>>,
    /// Cards forgotten at least [`LEECH_LAPSES`] times.
    pub leeches: Vec<u64>,
    /// Cards with a side longer than [`LONG_SIDE`] characters.
    pub long: Vec<u64>,
}

/// The part of the upgrade guide for one release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct GuideSection {
    pub version: String,
    pub guide: String,
}

#[derive(db::FromRow)]
struct CardRow {
    id: i64,
    deck_id: i64,
    deck: String,
    kind: String,
    front: String,
    back: String,
    cloze_index: Option<i32>,
    subskill_id: Option<i64>,
    level: Option<i16>,
    reps: Option<i32>,
    lapses: Option<i32>,
    stability: Option<f64>,
    core_version: Option<String>,
    core_commit: Option<String>,
    model: Option<String>,
    client: Option<String>,
    reviewed_version: Option<String>,
    reviewed_commit: Option<String>,
    reviewed_model: Option<String>,
    reviewed_client: Option<String>,
    reviewed_at: Option<Timestamp>,
}

#[derive(db::FromRow)]
struct CountRow {
    deck_id: i64,
    deck: String,
    core_version: Option<String>,
    core_commit: Option<String>,
    model: Option<String>,
    client: Option<String>,
    cards: i64,
}

#[derive(db::FromRow)]
struct IdRow {
    id: i64,
}

#[derive(db::FromRow)]
struct DuplicateRow {
    id: i64,
    kind: String,
    front_key: String,
    cloze_index: i32,
}

/// The filter as query parameters: a deck id or 0, and a model id with 0 for any model, 1 for
/// that model and 2 for no model.
fn parameters(filter: Filter<'_>) -> (i64, i32, String) {
    let deck_id = filter.deck.map_or(0, |deck| i64::try_from(deck.id).unwrap_or(i64::MAX));

    match filter.made_by {
        None => (deck_id, 0, String::new()),
        Some(MadeBy::Model(model)) => (deck_id, 1, model.clone()),
        Some(MadeBy::Unknown) => (deck_id, 2, String::new()),
    }
}

fn stamp(
    version: Option<String>,
    commit: Option<String>,
    model: Option<String>,
    client: Option<String>,
) -> Option<Stamp> {
    Some(Stamp {
        core_version: version?,
        core_commit: commit.unwrap_or_default(),
        model: model.unwrap_or_default(),
        client: client.unwrap_or_default(),
    })
}

/// How many of the learner's cards each stamp made, per deck.
pub async fn origins(user: &User, filter: Filter<'_>) -> laravel::Result<Vec<OriginCount>> {
    let user_id = user.id;
    let (deck_id, mode, model) = parameters(filter);

    let rows = db::query!(
        "SELECT cards.deck_id AS deck_id, decks.name AS deck, origins.core_version AS core_version,
                origins.core_commit AS core_commit, origins.model AS model, origins.client AS client,
                COUNT(*) AS cards
         FROM cards
         JOIN decks ON decks.id = cards.deck_id
         LEFT JOIN origins ON origins.id = cards.origin_id
         WHERE cards.user_id = {user_id}
           AND ({deck_id} = 0 OR cards.deck_id = {deck_id})
           AND ({mode} = 0
                OR ({mode} = 1 AND origins.model = {model})
                OR ({mode} = 2 AND COALESCE(origins.model, '') = ''))
         GROUP BY cards.deck_id, decks.name, origins.id
         ORDER BY decks.name, cards.deck_id, MIN(cards.id)"
    )
    .select_as::<CountRow>()
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| OriginCount {
            deck_id: row.deck_id.unsigned_abs(),
            deck: row.deck,
            made: stamp(row.core_version, row.core_commit, row.model, row.client),
            cards: row.cards.unsigned_abs(),
        })
        .collect())
}

/// A page of the learner's cards, oldest first, after the card `after`.
pub async fn cards(user: &User, filter: Filter<'_>, after: u64, limit: u64) -> laravel::Result<Vec<ReviewCard>> {
    rows(user, filter, after, limit, 0).await
}

/// One of the learner's cards with what made it and the latest review of it, or `None` for a card
/// that isn't theirs.
pub async fn card(user: &User, card_id: u64) -> laravel::Result<Option<ReviewCard>> {
    let only = i64::try_from(card_id).unwrap_or(i64::MAX);

    Ok(rows(user, Filter::default(), 0, 1, only).await?.into_iter().next())
}

async fn rows(user: &User, filter: Filter<'_>, after: u64, limit: u64, only: i64) -> laravel::Result<Vec<ReviewCard>> {
    let user_id = user.id;
    let (deck_id, mode, model) = parameters(filter);
    let after = i64::try_from(after).unwrap_or(i64::MAX);
    let limit = i64::try_from(limit.clamp(1, MOST_CARDS_PER_PAGE)).unwrap_or(1);

    let rows = db::query!(
        "SELECT cards.id AS id, cards.deck_id AS deck_id, decks.name AS deck, cards.kind AS kind,
                cards.front AS front, cards.back AS back, cards.cloze_index AS cloze_index,
                cards.subskill_id AS subskill_id, cards.level AS level,
                card_state.reps AS reps, card_state.lapses AS lapses, card_state.stability AS stability,
                origins.core_version AS core_version, origins.core_commit AS core_commit,
                origins.model AS model, origins.client AS client,
                reviewed.core_version AS reviewed_version, reviewed.core_commit AS reviewed_commit,
                reviewed.model AS reviewed_model, reviewed.client AS reviewed_client,
                cards.reviewed_at AS reviewed_at
         FROM cards
         JOIN decks ON decks.id = cards.deck_id
         LEFT JOIN card_state ON card_state.card_id = cards.id
         LEFT JOIN origins ON origins.id = cards.origin_id
         LEFT JOIN origins AS reviewed ON reviewed.id = cards.reviewed_origin_id
         WHERE cards.user_id = {user_id} AND cards.id > {after}
           AND ({only} = 0 OR cards.id = {only})
           AND ({deck_id} = 0 OR cards.deck_id = {deck_id})
           AND ({mode} = 0
                OR ({mode} = 1 AND origins.model = {model})
                OR ({mode} = 2 AND COALESCE(origins.model, '') = ''))
         ORDER BY cards.id
         LIMIT {limit}"
    )
    .select_as::<CardRow>()
    .await?;

    Ok(rows.into_iter().map(review_card).collect())
}

fn review_card(row: CardRow) -> ReviewCard {
    let kind = kind(&row.kind);
    let question = match (kind, row.cloze_index) {
        (CardKind::Cloze, Some(index)) => cloze::question(&row.front, index),
        _ => row.front.clone(),
    };
    let answer = match kind {
        CardKind::Cloze if row.back.is_empty() => cloze::answer(&row.front),
        CardKind::Cloze => format!("{}\n\n{}", cloze::answer(&row.front), row.back),
        _ => row.back.clone(),
    };

    ReviewCard {
        id: row.id.unsigned_abs(),
        deck_id: row.deck_id.unsigned_abs(),
        deck: row.deck,
        kind,
        question,
        answer,
        subskill_id: row.subskill_id.map(i64::unsigned_abs),
        level: row.level,
        reps: row.reps.unwrap_or(0),
        lapses: row.lapses.unwrap_or(0),
        stability_days: row.stability,
        made: stamp(row.core_version, row.core_commit, row.model, row.client),
        reviewed: stamp(
            row.reviewed_version,
            row.reviewed_commit,
            row.reviewed_model,
            row.reviewed_client,
        ),
        reviewed_at: row.reviewed_at,
    }
}

fn kind(text: &str) -> CardKind {
    match text {
        "reverse" => CardKind::Reverse,
        "cloze" => CardKind::Cloze,
        "custom" => CardKind::Custom,
        _ => CardKind::Basic,
    }
}

/// Duplicates, leeches and long cards among the cards the filter covers. A duplicate group is
/// listed when one of its cards is covered, with every card of the group.
pub async fn findings(user: &User, filter: Filter<'_>) -> laravel::Result<Findings> {
    let user_id = user.id;
    let (deck_id, mode, model) = parameters(filter);
    let most = i64::try_from(MOST_FINDINGS).unwrap_or(i64::MAX);
    let lapses = LEECH_LAPSES;
    let long_side = i64::try_from(LONG_SIDE).unwrap_or(i64::MAX);
    let most_rows = most.saturating_mul(25);

    let leeches = db::query!(
        "SELECT cards.id AS id
         FROM cards
         JOIN card_state ON card_state.card_id = cards.id
         LEFT JOIN origins ON origins.id = cards.origin_id
         WHERE cards.user_id = {user_id} AND card_state.lapses >= {lapses}
           AND ({deck_id} = 0 OR cards.deck_id = {deck_id})
           AND ({mode} = 0
                OR ({mode} = 1 AND origins.model = {model})
                OR ({mode} = 2 AND COALESCE(origins.model, '') = ''))
         ORDER BY card_state.lapses DESC, cards.id
         LIMIT {most}"
    )
    .select_as::<IdRow>()
    .await?;
    let long = db::query!(
        "SELECT cards.id AS id
         FROM cards
         LEFT JOIN origins ON origins.id = cards.origin_id
         WHERE cards.user_id = {user_id}
           AND (char_length(cards.front) > {long_side} OR char_length(cards.back) > {long_side})
           AND ({deck_id} = 0 OR cards.deck_id = {deck_id})
           AND ({mode} = 0
                OR ({mode} = 1 AND origins.model = {model})
                OR ({mode} = 2 AND COALESCE(origins.model, '') = ''))
         ORDER BY cards.id
         LIMIT {most}"
    )
    .select_as::<IdRow>()
    .await?;
    let duplicates = db::query!(
        "WITH keyed AS (
             SELECT cards.id, cards.deck_id, cards.kind, lower(btrim(cards.front)) AS front_key,
                    COALESCE(cards.cloze_index, 0) AS cloze_index, cards.origin_id
             FROM cards WHERE cards.user_id = {user_id}
         ),
         repeated AS (
             SELECT kind, front_key, cloze_index FROM keyed
             GROUP BY kind, front_key, cloze_index HAVING COUNT(*) > 1
         ),
         covered AS (
             SELECT DISTINCT keyed.kind, keyed.front_key, keyed.cloze_index
             FROM keyed
             JOIN repeated USING (kind, front_key, cloze_index)
             LEFT JOIN origins ON origins.id = keyed.origin_id
             WHERE ({deck_id} = 0 OR keyed.deck_id = {deck_id})
               AND ({mode} = 0
                    OR ({mode} = 1 AND origins.model = {model})
                    OR ({mode} = 2 AND COALESCE(origins.model, '') = ''))
         )
         SELECT keyed.id AS id, keyed.kind AS kind, keyed.front_key AS front_key, keyed.cloze_index AS cloze_index
         FROM keyed JOIN covered USING (kind, front_key, cloze_index)
         ORDER BY keyed.front_key, keyed.kind, keyed.cloze_index, keyed.id
         LIMIT {most_rows}"
    )
    .select_as::<DuplicateRow>()
    .await?;

    let mut groups: Vec<((String, String, i32), Vec<u64>)> = Vec::new();
    for row in duplicates {
        let key = (row.kind, row.front_key, row.cloze_index);
        match groups.last_mut() {
            Some((last, ids)) if *last == key => ids.push(row.id.unsigned_abs()),
            _ => groups.push((key, vec![row.id.unsigned_abs()])),
        }
    }
    let ids = |rows: Vec<IdRow>| rows.into_iter().map(|row| row.id.unsigned_abs()).collect();

    Ok(Findings {
        duplicates: groups
            .into_iter()
            .map(|(_, group)| group)
            .filter(|group| group.len() > 1)
            .take(MOST_FINDINGS)
            .collect(),
        leeches: ids(leeches),
        long: ids(long),
    })
}

/// The sections of the upgrade guide for releases newer than `oldest`, the oldest version among
/// the items reviewed, oldest release first. `None` stands for items older than stamps, which
/// get every section.
pub fn upgrade_guide(oldest: Option<&str>) -> Vec<GuideSection> {
    let mut sections: Vec<GuideSection> = guide_sections()
        .into_iter()
        .filter(|section| oldest.is_none_or(|oldest| compare(&section.version, oldest) == Ordering::Greater))
        .collect();
    sections.sort_by(|a, b| compare(&a.version, &b.version));

    sections
}

/// The oldest version among these counts, or `None` when one of them is older than stamps.
pub fn oldest_version(counts: &[OriginCount]) -> Option<String> {
    let mut oldest: Option<&str> = None;

    for count in counts {
        let version = count.made.as_ref()?.core_version.as_str();
        if oldest.is_none_or(|oldest| compare(version, oldest) == Ordering::Less) {
            oldest = Some(version);
        }
    }

    Some(oldest.unwrap_or(CORE_VERSION).to_owned())
}

/// Every section of `UPGRADING.md`, as written.
pub(crate) fn guide_sections() -> Vec<GuideSection> {
    let mut sections = Vec::new();
    let mut current: Option<(String, Vec<&str>)> = None;

    for line in GUIDE.lines() {
        if let Some(version) = line.strip_prefix("## ") {
            if let Some((version, lines)) = current.take() {
                sections.push(section(version, &lines));
            }
            current = Some((version.trim().to_owned(), Vec::new()));
        } else if let Some((_, lines)) = current.as_mut() {
            lines.push(line);
        }
    }
    if let Some((version, lines)) = current {
        sections.push(section(version, &lines));
    }

    sections
}

fn section(version: String, lines: &[&str]) -> GuideSection {
    GuideSection {
        version,
        guide: lines.join("\n").trim().to_owned(),
    }
}

/// Orders versions like `0.3.0` by their numbers, ignoring anything after a `-` or `+`.
pub(crate) fn compare(a: &str, b: &str) -> Ordering {
    numbers(a).cmp(&numbers(b))
}

fn numbers(version: &str) -> [u64; 3] {
    let mut parts = version
        .split(['-', '+'])
        .next()
        .unwrap_or_default()
        .split('.')
        .map(|part| part.trim().parse().unwrap_or(0));

    [(); 3].map(|()| parts.next().unwrap_or(0))
}
