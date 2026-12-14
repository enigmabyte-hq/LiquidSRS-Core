use laravel::db;
use laravel::model::{create, update as save};
use laravel::str::Uuid;

use crate::actions::archives;
use crate::actions::refusals::{Limit, over, refuse};
use crate::models::{Card, Deck, User};
use crate::support::names::Name;
use crate::support::{counts, storage};

pub const MOST_DECKS: u64 = 1_000;
pub const LONGEST_DESCRIPTION: usize = 1_000;

/// Make a deck for the learner. A learner has one deck of each name.
pub async fn create(user: &User, name: &Name, description: Option<&str>) -> laravel::Result<Deck> {
    let description = checked_description(description)?;

    counts::hold(user.id).await?;

    if find(user, name).await?.is_some() {
        return Err(refuse(format!("There is already a deck named \"{name}\".")));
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

/// Rename one of the learner's decks and set its description. Returns `None` for a deck that
/// isn't theirs.
pub async fn update(
    user: &User,
    deck_id: u64,
    name: &Name,
    description: Option<&str>,
) -> laravel::Result<Option<Deck>> {
    let description = checked_description(description)?;

    counts::hold(user.id).await?;

    let Some(mut deck) = Deck::first_where(Deck::id.eq(deck_id) & Deck::user_id.eq(user.id)).await? else {
        return Ok(None);
    };

    if find(user, name).await?.is_some_and(|other| other.id != deck.id) {
        return Err(refuse(format!("There is already a deck named \"{name}\".")));
    }

    save!(deck {
        name: name.as_str(),
        description: description.map(str::to_owned),
    })
    .await?;

    Ok(Some(deck))
}

/// Delete one of the learner's decks with its cards. Says whether there was such a deck. The uids
/// of the deck and its cards are kept, so that the delete reaches the servers the learner syncs with.
pub async fn delete(user: &User, deck_id: u64) -> laravel::Result<bool> {
    db::transaction(async |_| {
        let Some(deck) = Deck::first_where(Deck::id.eq(deck_id) & Deck::user_id.eq(user.id)).await? else {
            return Ok(false);
        };
        let mut uids: Vec<Uuid> = Card::query()
            .filter(Card::deck_id.eq(deck.id))
            .get()
            .await?
            .into_iter()
            .map(|card| card.uid)
            .collect();
        uids.push(deck.uid);

        Deck::query().filter(Deck::id.eq(deck.id)).delete().await?;
        archives::remember_deleted(user.id, &uids).await?;

        Ok(true)
    })
    .await
}

/// The caller holds the learner's turn, so the count can't change before the deck is written.
async fn create_counted(user: &User, name: &Name, description: Option<&str>) -> laravel::Result<Deck> {
    storage::check_room(user.id).await?;

    if Deck::query().filter(Deck::user_id.eq(user.id)).count().await? >= MOST_DECKS {
        return Err(over(
            Limit::Decks,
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

fn checked_description(description: Option<&str>) -> laravel::Result<Option<&str>> {
    let description = description.map(str::trim).filter(|description| !description.is_empty());

    if description.is_some_and(|description| description.chars().count() > LONGEST_DESCRIPTION) {
        return Err(refuse(format!(
            "A deck's description may be up to {LONGEST_DESCRIPTION} characters."
        )));
    }

    Ok(description)
}
