use laravel::model::update;

use crate::actions::cards::{self, NewCard};
use crate::actions::decks;
use crate::actions::refusals::refuse;
use crate::models::{CardSource, Deck, PublicDeck, PublicDeckCard, User};
use crate::support::counts;
use crate::support::names::Name;

/// Copy a public deck into the user's account. Adding the same deck twice returns the first copy.
pub async fn add_to_account(user: &User, public_deck: &PublicDeck) -> laravel::Result<Deck> {
    // The second of two requests at once waits here and then finds the first one's copy.
    counts::hold(user.id).await?;

    let copied = Deck::first_where(Deck::user_id.eq(user.id) & Deck::public_deck_id.eq(public_deck.id)).await?;

    if let Some(deck) = copied {
        return Ok(deck);
    }

    let refused = |message: String| refuse(message);
    let name = Name::new(&public_deck.title).map_err(|error| refused(error.to_string()))?;
    let notes = public_deck
        .cards()
        .order_by(PublicDeckCard::position)
        .order_by(PublicDeckCard::id)
        .get()
        .await?
        .into_iter()
        .map(|card| NewCard {
            kind: card.kind,
            front: card.front,
            back: card.back,
            html: card.html,
        })
        .collect();
    let notes = cards::checked(notes).map_err(refused)?;

    let mut deck = decks::find_or_create(user, &name).await?;

    update!(deck {
        public_deck_id: public_deck.id,
        description: &public_deck.description,
    })
    .await?;

    cards::create(&deck, notes, CardSource::PublicDeck).await?;

    Ok(deck)
}
