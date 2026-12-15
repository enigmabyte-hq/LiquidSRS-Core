//! Cleaning up a learner's decks after a review: edit, move, merge and delete cards and decks,
//! make and describe decks, and mark the cards that were looked at and kept as they are. Every change keeps the schedules and
//! review history of the cards it keeps.

use std::collections::BTreeSet;

use laravel::db;
use laravel::model::update;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::actions::cards::{self, CardEdit};
use crate::actions::decks;
use crate::actions::origins::{self, Maker};
use crate::actions::refusals::{Refusal, refuse};
use crate::models::{Card, Deck, User};
use crate::support::names::Name;

pub(crate) const MOST_CHANGES: usize = 100;
pub(crate) const MOST_CARDS_PER_CHANGE: usize = 100;

/// One change to the learner's decks.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum Change {
    /// New sides for a card. It keeps its kind, schedule and history, and any side left out.
    Edit {
        card_id: u64,
        #[serde(default)]
        front: Option<String>,
        /// An empty back removes it.
        #[serde(default)]
        back: Option<String>,
        /// For custom cards only.
        #[serde(default)]
        html: Option<String>,
    },
    /// Moves cards into a deck, made if the learner has none of that name.
    Move { card_ids: Vec<u64>, deck: String },
    /// Deletes cards with their history, which can't be undone.
    Delete { card_ids: Vec<u64> },
    /// Marks cards as reviewed and kept as they are, so the next review can skip them.
    Keep { card_ids: Vec<u64> },
    /// Makes an empty deck.
    CreateDeck {
        deck: String,
        #[serde(default)]
        description: Option<String>,
    },
    /// Renames a deck, sets its description, or both. An empty description removes it.
    RenameDeck {
        deck: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        description: Option<String>,
    },
    /// Moves every card of `deck` into `into` and deletes `deck`, which can't be undone.
    MergeDecks { deck: String, into: String },
    /// Deletes a deck with all of its cards and their history, which can't be undone.
    DeleteDeck { deck: String },
}

/// How many cards and decks the changes touched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Revised {
    pub edited: usize,
    pub moved: usize,
    pub deleted: usize,
    pub kept: usize,
    pub renamed: usize,
    pub merged: usize,
    pub decks_created: usize,
    pub decks_deleted: usize,
}

/// Says what is wrong with the first change that can't be made, before anything is read.
pub(crate) fn check(changes: &[Change]) -> Result<(), String> {
    if changes.is_empty() || changes.len() > MOST_CHANGES {
        return Err(format!("Send between 1 and {MOST_CHANGES} changes."));
    }

    for (number, change) in (1..).zip(changes) {
        let problem = match change {
            Change::Move { card_ids, .. } | Change::Delete { card_ids } | Change::Keep { card_ids }
                if card_ids.is_empty() || card_ids.len() > MOST_CARDS_PER_CHANGE =>
            {
                Some(format!("name between 1 and {MOST_CARDS_PER_CHANGE} cards"))
            }
            Change::Move { deck, .. } | Change::CreateDeck { deck, .. } | Change::DeleteDeck { deck } => {
                name(deck).err()
            }
            Change::RenameDeck {
                name: None,
                description: None,
                ..
            } => Some("give the deck a new name or a description".to_owned()),
            Change::RenameDeck { deck, name: new, .. } => name(deck)
                .and(new.as_deref().map_or(Ok(()), |new| name(new).map(drop)))
                .err(),
            Change::MergeDecks { deck, into } if deck.trim() == into.trim() => {
                Some("merge two different decks".to_owned())
            }
            Change::MergeDecks { deck, into } => name(deck).and(name(into)).err(),
            Change::Edit {
                front: None,
                back: None,
                html: None,
                ..
            } => Some("give the card a new front, back or HTML".to_owned()),
            Change::Edit { .. } | Change::Delete { .. } | Change::Keep { .. } => None,
        };
        if let Some(problem) = problem {
            return Err(format!("Change {number} must {problem}."));
        }
    }

    Ok(())
}

fn name(text: &str) -> Result<Name, String> {
    Name::new(text).map_err(|_| format!("name a deck in 1 to {} characters", Name::LONGEST))
}

/// Makes every change, in order, or none of them: the first change that can't be made refuses the
/// whole call.
pub(crate) async fn apply(user: &User, changes: Vec<Change>, maker: &Maker) -> laravel::Result<Revised> {
    check(&changes).map_err(refuse)?;

    db::transaction(async |_| {
        let origin_id = origins::stamp(user.id, maker).await?;
        let mut revised = Revised::default();

        for (number, change) in (1u32..).zip(changes) {
            let at = |message: String| refuse(format!("Change {number}: {message}"));
            // A refusal names the change it came from; any other error stays as it is.
            let named = |error: laravel::Error| match Refusal::of(&error) {
                Some(_) => at(error.to_string()),
                None => error,
            };

            match change {
                Change::Edit {
                    card_id,
                    front,
                    back,
                    html,
                } => {
                    let Some(card) = Card::first_where(Card::id.eq(card_id) & Card::user_id.eq(user.id)).await? else {
                        return Err(at(format!("the learner has no card {card_id}.")));
                    };
                    let edit = CardEdit {
                        front: front.unwrap_or(card.front),
                        back: back.unwrap_or(card.back),
                        html: html.or(card.html),
                    };
                    cards::update_by(user, card_id, &edit, maker).await.map_err(named)?;
                    mark_reviewed(user, &[card_id], origin_id).await?;
                    revised.edited = revised.edited.saturating_add(1);
                }
                Change::Move { card_ids, deck } => {
                    let ids = owned(user, &card_ids).await?.map_err(at)?;
                    let deck = decks::find_or_create(user, &name(&deck).map_err(at)?)
                        .await
                        .map_err(named)?;
                    move_cards(&ids, &deck).await?;
                    revised.moved = revised.moved.saturating_add(ids.len());
                }
                Change::Delete { card_ids } => {
                    let ids = owned(user, &card_ids).await?.map_err(at)?;
                    for id in &ids {
                        cards::delete(user, *id).await?;
                    }
                    revised.deleted = revised.deleted.saturating_add(ids.len());
                }
                Change::Keep { card_ids } => {
                    let ids = owned(user, &card_ids).await?.map_err(at)?;
                    mark_reviewed(user, &ids, origin_id).await?;
                    revised.kept = revised.kept.saturating_add(ids.len());
                }
                Change::CreateDeck { deck, description } => {
                    decks::create(user, &name(&deck).map_err(at)?, description.as_deref())
                        .await
                        .map_err(named)?;
                    revised.decks_created = revised.decks_created.saturating_add(1);
                }
                Change::RenameDeck {
                    deck,
                    name: new,
                    description,
                } => {
                    let deck = existing(user, &deck).await?.map_err(at)?;
                    let new = match new {
                        Some(new) => name(&new).map_err(at)?,
                        None => name(&deck.name).map_err(at)?,
                    };
                    let description = description.as_deref().or(deck.description.as_deref());
                    decks::update(user, deck.id, &new, description).await.map_err(named)?;
                    revised.renamed = revised.renamed.saturating_add(1);
                }
                Change::DeleteDeck { deck } => {
                    let deck = existing(user, &deck).await?.map_err(at)?;
                    let cards = Card::query().filter(Card::deck_id.eq(deck.id)).count().await?;
                    decks::delete(user, deck.id).await?;
                    revised.deleted = revised
                        .deleted
                        .saturating_add(usize::try_from(cards).unwrap_or(usize::MAX));
                    revised.decks_deleted = revised.decks_deleted.saturating_add(1);
                }
                Change::MergeDecks { deck, into } => {
                    let from = existing(user, &deck).await?.map_err(at)?;
                    let into = existing(user, &into).await?.map_err(at)?;
                    let ids: Vec<u64> = Card::query()
                        .filter(Card::deck_id.eq(from.id))
                        .get()
                        .await?
                        .into_iter()
                        .map(|card| card.id)
                        .collect();
                    move_cards(&ids, &into).await?;
                    decks::delete(user, from.id).await?;
                    revised.moved = revised.moved.saturating_add(ids.len());
                    revised.merged = revised.merged.saturating_add(1);
                }
            }
        }

        Ok(revised)
    })
    .await
}

/// The learner's cards among `card_ids`, once each, or which one isn't theirs.
async fn owned(user: &User, card_ids: &[u64]) -> laravel::Result<Result<Vec<u64>, String>> {
    let wanted: BTreeSet<u64> = card_ids.iter().copied().collect();
    let found: BTreeSet<u64> = Card::query()
        .filter(Card::user_id.eq(user.id) & Card::id.is_in(wanted.iter().copied().collect::<Vec<_>>()))
        .get()
        .await?
        .into_iter()
        .map(|card| card.id)
        .collect();

    Ok(match wanted.difference(&found).next() {
        Some(missing) => Err(format!("the learner has no card {missing}.")),
        None => Ok(found.into_iter().collect()),
    })
}

async fn existing(user: &User, deck: &str) -> laravel::Result<Result<Deck, String>> {
    let name = match name(deck) {
        Ok(name) => name,
        Err(problem) => return Ok(Err(problem)),
    };

    Ok(decks::find(user, &name)
        .await?
        .ok_or_else(|| format!("the learner has no deck named \"{}\".", deck.trim())))
}

async fn move_cards(ids: &[u64], deck: &Deck) -> laravel::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }

    update!(Card::query().filter(Card::id.is_in(ids.to_vec()) & Card::user_id.eq(deck.user_id)) {
        deck_id: deck.id,
    })
    .await?;

    Ok(())
}

/// Leaves `updated_at` alone, so a review that changed nothing isn't sent on as a change.
async fn mark_reviewed(user: &User, ids: &[u64], origin_id: u64) -> laravel::Result<()> {
    let user_id = user.id;
    let listed = serde_json::to_string(ids)?;

    db::query!(
        "UPDATE cards SET reviewed_origin_id = {origin_id}, reviewed_at = now()
         WHERE user_id = {user_id}
           AND id IN (SELECT listed.id::int8 FROM json_array_elements_text({listed}::json) AS listed (id))"
    )
    .statement()
    .await?;

    Ok(())
}
