use laravel::model::{BelongsTo, HasOne, model};
use laravel::prelude::*;
use laravel::str::Uuid;
use laravel::time::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::models::{Deck, User};
use crate::support::cloze;
use crate::support::scheduling::Memory;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Enum, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CardKind {
    #[default]
    Basic,
    Reverse,
    Cloze,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CardSource {
    #[default]
    Web,
    Mcp,
    Import,
    Tutor,
    PublicDeck,
}

#[model]
pub struct Card {
    pub id: u64,
    pub deck_id: u64,
    pub user_id: u64,
    #[default]
    pub kind: CardKind,
    pub front: String,
    pub back: String,
    #[serde(skip)]
    pub html: Option<String>,
    pub cloze_index: Option<i32>,
    #[default]
    pub source: CardSource,
    /// The tutor subskill this card practises, and how hard it is within it, from 1 to 5.
    pub subskill_id: Option<u64>,
    pub level: Option<i16>,
    /// Stays the same wherever the card is imported.
    #[default]
    pub uid: Uuid,
    /// The [`Origin`](crate::models::Origin) that wrote the card's current sides.
    #[serde(skip)]
    pub origin_id: Option<u64>,
    /// The [`Origin`](crate::models::Origin) of the latest review of the card's sides, and when.
    #[serde(skip)]
    pub reviewed_origin_id: Option<u64>,
    #[serde(skip)]
    pub reviewed_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub deck: BelongsTo<Deck>,
    #[belongs_to]
    pub user: BelongsTo<User>,
    #[has_one]
    pub state: HasOne<Option<CardState>>,
}

impl Card {
    pub fn question(&self) -> String {
        match (self.kind, self.cloze_index) {
            (CardKind::Cloze, Some(index)) => cloze::question(&self.front, index),
            _ => self.front.clone(),
        }
    }

    pub fn answer(&self) -> String {
        match self.kind {
            CardKind::Cloze if self.back.is_empty() => cloze::answer(&self.front),
            CardKind::Cloze => format!("{}\n\n{}", cloze::answer(&self.front), self.back),
            _ => self.back.clone(),
        }
    }
}

const SECONDS_PER_DAY: f64 = 86_400.0;

#[model(table = "card_state")]
pub struct CardState {
    pub id: u64,
    pub card_id: u64,
    pub user_id: u64,
    pub due_at: Timestamp,
    pub stability: Option<f64>,
    pub difficulty: Option<f64>,
    pub stability_fast: Option<f64>,
    #[default]
    pub reps: i32,
    #[default]
    pub lapses: i32,
    pub last_reviewed_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub card: BelongsTo<Card>,
}

impl CardState {
    /// Days since the card was last reviewed, or zero for a card never reviewed.
    pub fn elapsed_days(&self) -> f64 {
        self.last_reviewed_at.map_or(0.0, |last| {
            laravel::now().timestamp().duration_since(last).as_secs_f64().max(0.0) / SECONDS_PER_DAY
        })
    }

    pub fn memory(&self) -> Option<Memory> {
        Some(Memory {
            stability: self.stability?,
            difficulty: self.difficulty?,
            stability_fast: self.stability_fast.or(self.stability)?,
        })
    }
}

#[model(table = "card_history")]
pub struct Review {
    pub id: u64,
    pub card_id: u64,
    pub user_id: u64,
    pub grade: i16,
    #[default]
    pub source: CardSource,
    pub reviewed_at: Timestamp,
    pub elapsed_days: f64,
    pub scheduled_days: f64,
    pub stability: f64,
    pub difficulty: f64,
    pub retrievability: Option<f64>,
    pub request_id: Option<String>,
    /// Stays the same wherever the review is imported.
    #[default]
    pub uid: Uuid,

    #[belongs_to]
    pub card: BelongsTo<Card>,
}
