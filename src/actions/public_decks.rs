use laravel::model::update;

use crate::actions::cards::{self, NewCard};
use crate::actions::decks;
use crate::models::{CardSource, Deck, PublicDeck, PublicDeckCard, User};

/// Copy a public deck into the user's account. Adding the same deck twice returns the first copy.
pub async fn add_to_account(user: &User, public_deck: &PublicDeck) -> laravel::Result<Deck> {
    let copied = Deck::first_where(Deck::user_id.eq(user.id) & Deck::public_deck_id.eq(public_deck.id)).await?;

    if let Some(deck) = copied {
        return Ok(deck);
    }

    let mut deck = decks::find_or_create(user, &public_deck.title).await?;

    update!(deck {
        public_deck_id: public_deck.id,
        description: &public_deck.description,
    })
    .await?;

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

    cards::create(&deck, notes, CardSource::PublicDeck).await?;

    Ok(deck)
}
