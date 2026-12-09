use laravel::model::{BelongsTo, HasMany, model};
use laravel::time::Timestamp;

use crate::models::CardKind;

#[model(route_key = "slug")]
pub struct PublicDeck {
    pub id: u64,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub language: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[has_many]
    pub cards: HasMany<PublicDeckCard>,
}

#[model]
pub struct PublicDeckCard {
    pub id: u64,
    pub public_deck_id: u64,
    #[default]
    pub position: i32,
    #[default]
    pub kind: CardKind,
    pub front: String,
    pub back: String,
    #[serde(skip)]
    pub html: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub public_deck: BelongsTo<PublicDeck>,
}
