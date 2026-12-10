use laravel::model::create;

use crate::models::{Deck, User};
use crate::support::counts;
use crate::support::names::Name;

pub const MOST_DECKS: u64 = 1_000;
pub const LONGEST_DESCRIPTION: usize = 1_000;

/// Make a deck for the learner. A learner has one deck of each name.
pub async fn create(user: &User, name: &Name, description: Option<&str>) -> laravel::Result<Deck> {
    let description = description.map(str::trim).filter(|description| !description.is_empty());

    if description.is_some_and(|description| description.chars().count() > LONGEST_DESCRIPTION) {
        return Err(laravel::abort_with(
            422,
            format!("A deck's description may be up to {LONGEST_DESCRIPTION} characters."),
        ));
    }

    counts::hold(user.id).await?;

    if find(user, name).await?.is_some() {
        return Err(laravel::abort_with(
            422,
            format!("There is already a deck named \"{name}\"."),
        ));
    }

    create_counted(user, name, description).await
}

pub async fn find(user: &User, name: &Name) -> laravel::Result<Option<Deck>> {
    Deck::first_where(Deck::user_id.eq(user.id) & Deck::name.eq(name.as_str())).await
}

pub async fn find_or_create(user: &User, name: &Name) -> laravel::Result<Deck> {
    if let Some(deck) = find(user, name).await? {
        return Ok(deck);
    }
    counts::hold(user.id).await?;

    // Another request may have made it while this one waited its turn.
    match find(user, name).await? {
        Some(deck) => Ok(deck),
        None => create_counted(user, name, None).await,
    }
}

/// Delete one of the learner's decks with its cards. Says whether there was such a deck.
pub async fn delete(user: &User, deck_id: u64) -> laravel::Result<bool> {
    let deleted = Deck::query()
        .filter(Deck::id.eq(deck_id) & Deck::user_id.eq(user.id))
        .delete()
        .await?;

    Ok(deleted > 0)
}

/// The caller holds the learner's turn, so the count can't change before the deck is written.
async fn create_counted(user: &User, name: &Name, description: Option<&str>) -> laravel::Result<Deck> {
    if user.decks().count().await? >= MOST_DECKS {
        return Err(laravel::abort_with(
            422,
            format!("A learner may have up to {MOST_DECKS} decks. Add these cards to an existing deck."),
        ));
    }

    create!(Deck {
        user_id: user.id,
        name: name.as_str(),
        description: description.map(str::to_owned),
    })
    .await
}
