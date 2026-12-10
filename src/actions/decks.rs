use laravel::model::create;

use crate::models::{Deck, User};
use crate::support::counts;
use crate::support::names::Name;

pub const MOST_DECKS: u64 = 1_000;

pub async fn find_or_create(user: &User, name: &Name) -> laravel::Result<Deck> {
    let name = name.as_str();

    if let Some(deck) = Deck::first_where(Deck::user_id.eq(user.id) & Deck::name.eq(name)).await? {
        return Ok(deck);
    }
    counts::hold(user.id).await?;

    if user.decks().count().await? >= MOST_DECKS {
        return Err(laravel::abort_with(
            422,
            format!("A learner may have up to {MOST_DECKS} decks. Add these cards to an existing deck."),
        ));
    }

    Deck::first_or_create(Deck::user_id.eq(user.id) & Deck::name.eq(name), create!(Deck { .. })).await
}
