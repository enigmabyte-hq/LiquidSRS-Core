use std::collections::HashMap;

use laravel::db;
use laravel::prelude::*;
use laravel::time::civil::Date;
use serde::Serialize;

use crate::models::{Card, CardKind, CardState, Deck, Review, User};
use crate::support::scheduling::{self, Intervals};

#[derive(Clone, Debug, Serialize)]
pub struct StudyCard {
    pub id: u64,
    pub deck_id: u64,
    pub kind: CardKind,
    pub question: String,
    pub answer: String,
    pub has_custom_layout: bool,
    /// The card's own HTML layout, shown in a sandboxed frame by the study view.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    pub reps: i32,
    pub lapses: i32,
    /// How long each grade would put the card away for, in days.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_intervals_days: Option<Intervals>,
}

impl StudyCard {
    pub fn new(card: &Card, state: Option<&CardState>) -> Self {
        Self {
            id: card.id,
            deck_id: card.deck_id,
            kind: card.kind,
            question: card.question(),
            answer: card.answer(),
            has_custom_layout: card.html.is_some(),
            html: card.html.clone(),
            reps: state.map_or(0, |state| state.reps),
            lapses: state.map_or(0, |state| state.lapses),
            next_intervals_days: scheduling::intervals(
                state.and_then(CardState::memory),
                state.map_or(0.0, CardState::elapsed_days),
            )
            .ok(),
        }
    }
}

pub async fn due_cards(user: &User, deck: Option<&Deck>, limit: u64) -> laravel::Result<Vec<StudyCard>> {
    let mut query = CardState::query()
        .filter(CardState::user_id.eq(user.id) & CardState::due_at.le(laravel::now()))
        .with(CardState::card)
        .order_by(CardState::due_at)
        .order_by(CardState::id)
        .limit(limit);

    if let Some(deck) = deck {
        let in_deck = Card::query().filter(Card::deck_id.eq(deck.id)).select_column(Card::id);

        query = query.filter(CardState::card_id.is_in(in_deck));
    }

    let states = query.get().await?;

    Ok(states
        .iter()
        .map(|state| StudyCard::new(&state.card, Some(state)))
        .collect())
}

#[derive(db::FromRow)]
struct DeckDue {
    deck_id: i64,
    due: i64,
}

pub async fn due_counts(user: &User) -> laravel::Result<HashMap<u64, i64>> {
    let user_id = user.id;
    let now = laravel::now().timestamp();

    let rows = db::query!(
        "SELECT cards.deck_id AS deck_id, COUNT(*) AS due
         FROM card_state
         JOIN cards ON cards.id = card_state.card_id
         WHERE card_state.user_id = {user_id} AND card_state.due_at <= {now}
         GROUP BY cards.deck_id"
    )
    .select_as::<DeckDue>()
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| (row.deck_id.unsigned_abs(), row.due))
        .collect())
}

#[derive(Clone, Debug, Serialize)]
pub struct DeckOverview {
    pub id: u64,
    pub name: String,
    pub description: Option<String>,
    pub cards: u64,
    pub due: i64,
}

pub async fn decks(user: &User) -> laravel::Result<Vec<DeckOverview>> {
    let due = due_counts(user).await?;
    let decks = user.decks().with_count(Deck::cards).order_by(Deck::name).get().await?;

    Ok(decks
        .into_iter()
        .map(|deck| DeckOverview {
            id: deck.id,
            due: due.get(&deck.id).copied().unwrap_or(0),
            cards: deck.cards.count(),
            name: deck.name,
            description: deck.description,
        })
        .collect())
}

#[derive(Clone, Debug, Serialize)]
pub struct Slipping {
    pub card_id: u64,
    pub question: String,
    pub lapses: i32,
}

#[derive(Clone, Debug, Serialize)]
pub struct Summary {
    pub total_cards: u64,
    pub due_now: u64,
    pub reviews_today: u64,
    pub reviews_last_7_days: u64,
    pub streak_days: u32,
    /// Share of the last 30 days' reviews of previously seen cards that weren't graded Again.
    pub retention_last_30_days: Option<f64>,
    pub slipping: Vec<Slipping>,
}

pub async fn summary(user: &User) -> laravel::Result<Summary> {
    let now = laravel::now();
    let reviews = || Review::query().filter(Review::user_id.eq(user.id));
    let recalls =
        || reviews().filter(Review::reviewed_at.ge(now.minus(30.days())) & Review::retrievability.is_not_null());

    let recalled = recalls().count().await?;
    let remembered = recalls().filter(Review::grade.gt(1)).count().await?;

    let slipping = CardState::query()
        .filter(CardState::user_id.eq(user.id) & CardState::lapses.gt(0))
        .with(CardState::card)
        .order_by(CardState::lapses.desc())
        .order_by(CardState::id)
        .limit(5)
        .get()
        .await?;

    Ok(Summary {
        total_cards: Card::query().filter(Card::user_id.eq(user.id)).count().await?,
        due_now: CardState::query()
            .filter(CardState::user_id.eq(user.id) & CardState::due_at.le(&now))
            .count()
            .await?,
        reviews_today: reviews()
            .filter(Review::reviewed_at.ge(now.start_of_day()?))
            .count()
            .await?,
        reviews_last_7_days: reviews()
            .filter(Review::reviewed_at.ge(now.minus(7.days())))
            .count()
            .await?,
        streak_days: streak(user, now.date()).await?,
        retention_last_30_days: (recalled > 0).then(|| remembered as f64 / recalled as f64),
        slipping: slipping
            .iter()
            .map(|state| Slipping {
                card_id: state.card_id,
                question: state.card.question(),
                lapses: state.lapses,
            })
            .collect(),
    })
}

/// Consecutive UTC days with a review, ending today or, before today's first review, yesterday.
async fn streak(user: &User, today: Date) -> laravel::Result<u32> {
    let user_id = user.id;

    let days = db::query!(
        "SELECT DISTINCT reviewed_at::date AS day FROM card_history
         WHERE user_id = {user_id} ORDER BY day DESC LIMIT 3660"
    )
    .select_as::<Date>()
    .await?;

    let mut streak = 0;
    let mut expected = today;

    for day in days {
        if streak == 0 && day == today.yesterday()? {
            expected = day;
        }
        if day != expected {
            break;
        }

        streak += 1;
        expected = expected.yesterday()?;
    }

    Ok(streak)
}
