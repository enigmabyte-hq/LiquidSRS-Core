use std::collections::HashMap;

use laravel::db;
use laravel::prelude::*;
use laravel::time::civil::Date;
use serde::Serialize;

use crate::models::{Card, CardKind, CardSource, CardState, Deck, Review, User};
use crate::support::limits;
use crate::support::scheduling::{self, Intervals};

#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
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
    /// The tutor subskill the card practises, and its difficulty there from 1 to 5.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subskill_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<i16>,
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
            subskill_id: card.subskill_id,
            level: card.level,
            next_intervals_days: scheduling::intervals(
                state.and_then(CardState::memory),
                state.map_or(0.0, CardState::elapsed_days),
            )
            .ok(),
        }
    }
}

/// Every due review first, oldest first, then never-studied cards, up to what's left of the day's
/// allowance unless the learner chose another number.
pub const MOST_CARDS_PER_ROUND: u64 = 200;

#[derive(Clone, Copy, Debug, Default)]
pub struct RoundSize {
    /// How many due reviews the learner wants. All of them, up to the round's limit, when unset.
    pub reviews: Option<u64>,
    /// How many new cards the learner wants. What's left of the day's allowance when unset.
    pub new_cards: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct Round {
    pub cards: Vec<StudyCard>,
    /// Reviews due now, including any this round leaves for the next.
    pub reviews_due: u64,
    /// New cards the day's allowance still covers after this round.
    pub new_cards_left_today: u64,
    /// Whether another round would find cards, given the learner's choices.
    pub more_waiting: bool,
}

/// Which of the learner's cards a round draws from. Every card when empty.
#[derive(Clone, Copy, Debug, Default)]
pub struct Scope<'a> {
    pub deck: Option<&'a Deck>,
    /// A tutor subskill, with the subskills that are parts of it.
    pub subskill_id: Option<u64>,
}

pub async fn round(user: &User, scope: Scope<'_>, size: RoundSize) -> laravel::Result<Round> {
    let branch = match scope.subskill_id {
        Some(subskill_id) => branch(subskill_id).await?,
        None => Vec::new(),
    };
    let in_scope = || {
        if scope.deck.is_none() && scope.subskill_id.is_none() {
            return None;
        }
        let mut cards = Card::query();
        if let Some(deck) = scope.deck {
            cards = cards.filter(Card::deck_id.eq(deck.id));
        }
        if scope.subskill_id.is_some() {
            cards = cards.filter(Card::subskill_id.is_in(branch.clone()));
        }
        Some(cards.select_column(Card::id))
    };
    let due = || {
        let query = CardState::query()
            .filter(CardState::user_id.eq(user.id) & CardState::due_at.le(laravel::now()) & CardState::reps.gt(0));
        match in_scope() {
            Some(cards) => query.filter(CardState::card_id.is_in(cards)),
            None => query,
        }
    };
    let unstudied = || {
        let query = CardState::query().filter(CardState::user_id.eq(user.id) & CardState::reps.eq(0));
        match in_scope() {
            Some(cards) => query.filter(CardState::card_id.is_in(cards)),
            None => query,
        }
    };

    let reviews_due = due().count().await?;
    let review_limit = size.reviews.unwrap_or(reviews_due).min(MOST_CARDS_PER_ROUND);
    let reviews = due()
        .with(CardState::card)
        .order_by(CardState::due_at)
        .order_by(CardState::id)
        .limit(review_limit)
        .get()
        .await?;

    let allowance = limits::of(user.id).await?.new_cards_per_day;
    let left_today = allowance.saturating_sub(new_cards_started_today(user).await?);
    let new_limit = size
        .new_cards
        .unwrap_or(left_today)
        .min(MOST_CARDS_PER_ROUND.saturating_sub(reviews.len() as u64));
    let unstudied_count = unstudied().count().await?;
    let new_cards = if new_limit == 0 {
        Vec::new()
    } else {
        unstudied()
            .with(CardState::card)
            .order_by(CardState::card_id)
            .limit(new_limit)
            .get()
            .await?
    };

    let new_left_today = left_today.saturating_sub(new_cards.len() as u64);
    let more_reviews = reviews_due > reviews.len() as u64 && size.reviews.is_none();
    let more_new = unstudied_count > new_cards.len() as u64 && new_left_today > 0 && size.new_cards.is_none();

    Ok(Round {
        cards: reviews
            .iter()
            .chain(&new_cards)
            .map(|state| StudyCard::new(&state.card, Some(state)))
            .collect(),
        reviews_due,
        new_cards_left_today: new_left_today,
        more_waiting: more_reviews || more_new,
    })
}

/// A card's first review is the only one graded without a memory to recall from. Cards the tutor
/// credits aren't studied, so they don't use up the day's new cards.
async fn new_cards_started_today(user: &User) -> laravel::Result<u64> {
    Review::query()
        .filter(
            Review::user_id.eq(user.id)
                & Review::retrievability.is_null()
                & Review::source.ne(CardSource::Tutor)
                & Review::reviewed_at.ge(laravel::now().start_of_day()?),
        )
        .count()
        .await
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
#[non_exhaustive]
pub struct DeckOverview {
    pub id: u64,
    pub name: String,
    pub description: Option<String>,
    pub cards: u64,
    pub due: i64,
}

pub async fn decks(user: &User) -> laravel::Result<Vec<DeckOverview>> {
    let due = due_counts(user).await?;
    let decks = Deck::query()
        .filter(Deck::user_id.eq(user.id))
        .with_count(Deck::cards)
        .order_by(Deck::name)
        .get()
        .await?;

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
#[non_exhaustive]
pub struct Slipping {
    pub card_id: u64,
    pub question: String,
    pub lapses: i32,
}

#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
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

/// The learner's study across all their cards, or only one deck's when one is given.
pub async fn summary(user: &User, deck: Option<&Deck>) -> laravel::Result<Summary> {
    let now = laravel::now();
    let in_deck = |deck: &Deck| {
        Card::query()
            .filter(Card::user_id.eq(user.id) & Card::deck_id.eq(deck.id))
            .select_column(Card::id)
    };
    let reviews = || {
        let reviews = Review::query().filter(Review::user_id.eq(user.id));
        match deck {
            Some(deck) => reviews.filter(Review::card_id.is_in(in_deck(deck))),
            None => reviews,
        }
    };
    let states = || {
        let states = CardState::query().filter(CardState::user_id.eq(user.id));
        match deck {
            Some(deck) => states.filter(CardState::card_id.is_in(in_deck(deck))),
            None => states,
        }
    };
    let cards = || {
        let cards = Card::query().filter(Card::user_id.eq(user.id));
        match deck {
            Some(deck) => cards.filter(Card::deck_id.eq(deck.id)),
            None => cards,
        }
    };
    let recalls =
        || reviews().filter(Review::reviewed_at.ge(now.minus(30.days())) & Review::retrievability.is_not_null());

    let recalled = recalls().count().await?;
    let remembered = recalls().filter(Review::grade.gt(1)).count().await?;

    let slipping = states()
        .filter(CardState::lapses.gt(0))
        .with(CardState::card)
        .order_by(CardState::lapses.desc())
        .order_by(CardState::id)
        .limit(5)
        .get()
        .await?;

    Ok(Summary {
        total_cards: cards().count().await?,
        due_now: states().filter(CardState::due_at.le(&now)).count().await?,
        reviews_today: reviews()
            .filter(Review::reviewed_at.ge(now.start_of_day()?))
            .count()
            .await?,
        reviews_last_7_days: reviews()
            .filter(Review::reviewed_at.ge(now.minus(7.days())))
            .count()
            .await?,
        streak_days: streak(user, deck, now.date()).await?,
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
async fn streak(user: &User, deck: Option<&Deck>, today: Date) -> laravel::Result<u32> {
    let user_id = user.id;

    let days = match deck.map(|deck| deck.id) {
        None => {
            db::query!(
                "SELECT DISTINCT reviewed_at::date AS day FROM card_history
             WHERE user_id = {user_id} ORDER BY day DESC LIMIT 3660"
            )
            .select_as::<Date>()
            .await?
        }
        Some(deck_id) => {
            db::query!(
                "SELECT DISTINCT reviewed_at::date AS day FROM card_history
             WHERE user_id = {user_id}
               AND card_id IN (SELECT id FROM cards WHERE user_id = {user_id} AND deck_id = {deck_id})
             ORDER BY day DESC LIMIT 3660"
            )
            .select_as::<Date>()
            .await?
        }
    };

    let mut streak = 0u32;
    let mut expected = today;

    for day in days {
        if streak == 0 && day == today.yesterday()? {
            expected = day;
        }
        if day != expected {
            break;
        }

        streak = streak.saturating_add(1);
        expected = expected.yesterday()?;
    }

    Ok(streak)
}

#[derive(db::FromRow)]
struct BranchRow {
    id: i64,
}

/// A subskill and every subskill that is a part of it, at any depth.
async fn branch(subskill_id: u64) -> laravel::Result<Vec<u64>> {
    let rows = db::query!(
        "WITH RECURSIVE branch AS (
             SELECT id FROM subskills WHERE id = {subskill_id}
             UNION
             SELECT subskills.id FROM subskills JOIN branch ON subskills.parent_id = branch.id
         )
         SELECT id FROM branch"
    )
    .select_as::<BranchRow>()
    .await?;

    Ok(rows.into_iter().map(|row| row.id.unsigned_abs()).collect())
}
