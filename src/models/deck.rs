use laravel::model::{BelongsTo, Faker, HasMany, IntoCreate, create, factory, model};
use laravel::str::Uuid;
use laravel::time::Timestamp;

use crate::models::{Card, User};

#[model]
pub struct Deck {
    pub id: u64,
    pub user_id: u64,
    pub public_deck_id: Option<u64>,
    pub name: String,
    pub description: Option<String>,
    /// Stays the same wherever the deck is imported.
    #[default]
    pub uid: Uuid,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub user: BelongsTo<User>,
    #[has_many]
    pub cards: HasMany<Card>,
}

#[factory(Deck)]
pub struct DeckFactory;

impl DeckFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Deck> {
        create!(Deck {
            user: User::factory(),
            name: fake.sentence(),
        })
    }
}
