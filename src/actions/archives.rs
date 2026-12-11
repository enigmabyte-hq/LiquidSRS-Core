//! A learner's archive: every deck, its cards and each card's reviews, in one file another
//! LiquidSRS server can import. Decks, cards and reviews keep their uids, so importing an archive
//! again adds only what is new, and a card's schedule is worked out again from all its reviews.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::num::NonZeroU64;

use laravel::db;
use laravel::model::{create, update};
use laravel::str::Uuid;
use laravel::time::{SignedDuration, Timestamp, Unit};
use serde::{Deserialize, Serialize};

use crate::actions::cards::{self, LONGEST_HTML, LONGEST_TEXT};
use crate::actions::decks::{LONGEST_DESCRIPTION, MOST_DECKS};
use crate::actions::refusals::{Limit, over, refuse};
use crate::models::{Card, CardKind, CardSource, CardState, Deck, Review, User};
use crate::support::names::Name;
use crate::support::scheduling::{self, Grade, Memory};
use crate::support::{cloze, counts, limits};

/// The archive format this version writes and reads.
pub const FORMAT: u32 = 1;
pub const MOST_REVIEWS_PER_CARD: usize = 1_000;

const SECONDS_PER_DAY: f64 = 86_400.0;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Archive {
    pub liquidsrs_archive: u32,
    pub decks: Vec<ArchivedDeck>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ArchivedDeck {
    pub uid: Uuid,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub cards: Vec<ArchivedCard>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ArchivedCard {
    pub uid: Uuid,
    pub kind: CardKind,
    pub front: String,
    #[serde(default)]
    pub back: String,
    #[serde(default)]
    pub html: Option<String>,
    #[serde(default)]
    pub cloze_index: Option<i32>,
    #[serde(default)]
    pub reviews: Vec<ArchivedReview>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ArchivedReview {
    pub uid: Uuid,
    pub grade: Grade,
    pub reviewed_at: Timestamp,
}

/// How many decks, cards and reviews an import added.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Imported {
    pub decks: usize,
    pub cards: usize,
    pub reviews: usize,
}

pub async fn export(user: &User) -> laravel::Result<Archive> {
    let decks = Deck::query()
        .filter(Deck::user_id.eq(user.id))
        .order_by(Deck::id)
        .get()
        .await?;
    let cards = Card::query()
        .filter(Card::user_id.eq(user.id))
        .order_by(Card::id)
        .get()
        .await?;
    let reviews = Review::query()
        .filter(Review::user_id.eq(user.id))
        .order_by(Review::reviewed_at)
        .order_by(Review::id)
        .get()
        .await?;

    let mut reviews_of: HashMap<u64, Vec<ArchivedReview>> = HashMap::new();

    for review in reviews {
        if let Some(grade) = Grade::from_number(review.grade) {
            reviews_of.entry(review.card_id).or_default().push(ArchivedReview {
                uid: review.uid,
                grade,
                reviewed_at: review.reviewed_at,
            });
        }
    }

    let mut cards_of: HashMap<u64, Vec<ArchivedCard>> = HashMap::new();

    for card in cards {
        cards_of.entry(card.deck_id).or_default().push(ArchivedCard {
            uid: card.uid,
            kind: card.kind,
            reviews: reviews_of.remove(&card.id).unwrap_or_default(),
            front: card.front,
            back: card.back,
            html: card.html,
            cloze_index: card.cloze_index,
        });
    }

    Ok(Archive {
        liquidsrs_archive: FORMAT,
        decks: decks
            .into_iter()
            .map(|deck| ArchivedDeck {
                uid: deck.uid,
                cards: cards_of.remove(&deck.id).unwrap_or_default(),
                name: deck.name,
                description: deck.description,
            })
            .collect(),
    })
}

/// Says what is wrong with the first part of the archive that can't be imported.
pub fn check(archive: &Archive, now: Timestamp) -> Result<(), String> {
    if archive.liquidsrs_archive != FORMAT {
        return Err(format!(
            "This archive is in format {}, and this server reads format {FORMAT}.",
            archive.liquidsrs_archive
        ));
    }
    if archive.decks.len() as u64 > MOST_DECKS {
        return Err(format!("An archive may hold up to {MOST_DECKS} decks."));
    }

    let mut names = HashSet::new();
    let mut uids = HashSet::new();

    for deck in &archive.decks {
        let name =
            Name::new(&deck.name).map_err(|error| format!("The deck \"{}\" can't be imported. {error}", deck.name))?;

        if !names.insert(name.as_str().to_owned()) {
            return Err(format!("The archive has two decks named \"{name}\"."));
        }
        if deck
            .description
            .as_deref()
            .is_some_and(|description| description.trim().chars().count() > LONGEST_DESCRIPTION)
        {
            return Err(format!(
                "A deck's description may be up to {LONGEST_DESCRIPTION} characters."
            ));
        }
        if !uids.insert(deck.uid) {
            return Err(format!("The archive uses the uid {} twice.", deck.uid));
        }

        for card in &deck.cards {
            check_card(card)?;

            if !uids.insert(card.uid) {
                return Err(format!("The archive uses the uid {} twice.", card.uid));
            }

            for review in &card.reviews {
                if review.reviewed_at > now {
                    return Err("A review in the archive is dated in the future.".to_owned());
                }
                if !uids.insert(review.uid) {
                    return Err(format!("The archive uses the uid {} twice.", review.uid));
                }
            }
        }
    }

    Ok(())
}

fn check_card(card: &ArchivedCard) -> Result<(), String> {
    if card.front.trim().is_empty() {
        return Err("Every card needs a front.".to_owned());
    }
    if card.front.chars().count() > LONGEST_TEXT || card.back.chars().count() > LONGEST_TEXT {
        return Err(format!(
            "A card's front and back may each be up to {LONGEST_TEXT} characters."
        ));
    }
    if card.reviews.len() > MOST_REVIEWS_PER_CARD {
        return Err(format!("A card may come with up to {MOST_REVIEWS_PER_CARD} reviews."));
    }

    let html = card.html.as_deref().filter(|html| !html.trim().is_empty());

    match card.kind {
        CardKind::Custom if html.is_none() => Err("A custom card needs its HTML.".to_owned()),
        CardKind::Custom if html.is_some_and(|html| html.len() > LONGEST_HTML) => {
            Err(format!("A custom card's HTML may be up to {LONGEST_HTML} bytes."))
        }
        CardKind::Custom => Ok(()),
        _ if html.is_some() => Err("Only a custom card has HTML.".to_owned()),
        CardKind::Cloze => match card.cloze_index {
            Some(index) if cloze::indexes(card.front.trim()).contains(&index) => Ok(()),
            _ => Err("A cloze card names one of the deletions in its front.".to_owned()),
        },
        _ if card.cloze_index.is_some() => Err("Only a cloze card names a deletion.".to_owned()),
        CardKind::Reverse if card.back.trim().is_empty() => Err("A reverse card needs a back.".to_owned()),
        CardKind::Basic | CardKind::Reverse => Ok(()),
    }
}

/// Adds the decks, cards and reviews of `archive` that the learner doesn't have yet. A deck is
/// matched by uid, then by name; a card or review by uid. Every card that gains a review has its
/// schedule worked out again from all of its reviews, in the order they happened.
pub async fn import(user: &User, archive: &Archive) -> laravel::Result<Imported> {
    let now = laravel::now().timestamp();

    check(archive, now).map_err(refuse)?;

    db::transaction(async |_| {
        counts::hold(user.id).await?;

        let decks = Deck::query().filter(Deck::user_id.eq(user.id)).get().await?;
        let cards = Card::query().filter(Card::user_id.eq(user.id)).get().await?;
        let reviews = Review::query().filter(Review::user_id.eq(user.id)).get().await?;

        let deck_by_uid: HashMap<Uuid, u64> = decks.iter().map(|deck| (deck.uid, deck.id)).collect();
        let deck_by_name: HashMap<&str, u64> = decks.iter().map(|deck| (deck.name.as_str(), deck.id)).collect();
        let mut card_by_uid: HashMap<Uuid, u64> = cards.iter().map(|card| (card.uid, card.id)).collect();
        let known_reviews: HashSet<Uuid> = reviews.iter().map(|review| review.uid).collect();

        let new_decks = archive
            .decks
            .iter()
            .filter(|deck| !deck_by_uid.contains_key(&deck.uid) && !deck_by_name.contains_key(deck.name.trim()))
            .count();
        let new_cards: Vec<&ArchivedCard> = archive
            .decks
            .iter()
            .flat_map(|deck| &deck.cards)
            .filter(|card| !card_by_uid.contains_key(&card.uid))
            .collect();
        let new_reviews: Vec<(Uuid, &ArchivedReview)> = archive
            .decks
            .iter()
            .flat_map(|deck| &deck.cards)
            .flat_map(|card| card.reviews.iter().map(move |review| (card.uid, review)))
            .filter(|(_, review)| !known_reviews.contains(&review.uid))
            .collect();

        check_room(user, decks.len(), new_decks, &new_cards, &new_reviews).await?;

        let mut imported = Imported::default();
        let mut rescheduled = BTreeSet::new();

        for archived in &archive.decks {
            let name = archived.name.trim();
            let deck_id = match deck_by_uid.get(&archived.uid).or_else(|| deck_by_name.get(name)) {
                Some(&id) => id,
                None => {
                    imported.decks = imported.decks.saturating_add(1);

                    create!(Deck {
                        user_id: user.id,
                        name,
                        description: archived
                            .description
                            .as_deref()
                            .map(str::trim)
                            .filter(|description| !description.is_empty())
                            .map(str::to_owned),
                        uid: archived.uid,
                    })
                    .await?
                    .id
                }
            };

            for card in &archived.cards {
                if card_by_uid.contains_key(&card.uid) {
                    continue;
                }
                imported.cards = imported.cards.saturating_add(1);

                let made = create!(Card {
                    deck_id,
                    user_id: user.id,
                    kind: card.kind,
                    front: card.front.trim(),
                    back: card.back.trim(),
                    html: card.html.clone().filter(|_| card.kind == CardKind::Custom),
                    cloze_index: card.cloze_index,
                    source: CardSource::Import,
                    uid: card.uid,
                })
                .await?;

                create!(CardState {
                    card_id: made.id,
                    user_id: user.id,
                    due_at: now,
                })
                .await?;

                card_by_uid.insert(card.uid, made.id);
            }
        }

        for (card_uid, review) in new_reviews {
            let Some(&card_id) = card_by_uid.get(&card_uid) else {
                continue;
            };
            imported.reviews = imported.reviews.saturating_add(1);

            create!(Review {
                card_id,
                user_id: user.id,
                grade: review.grade.number(),
                source: CardSource::Import,
                reviewed_at: review.reviewed_at.round(Unit::Microsecond)?,
                elapsed_days: 0.0,
                scheduled_days: 0.0,
                stability: 0.0,
                difficulty: 0.0,
                uid: review.uid,
            })
            .await?;

            rescheduled.insert(card_id);
        }

        for card_id in rescheduled {
            reschedule(user, card_id).await?;
        }

        Ok(imported)
    })
    .await
}

async fn check_room(
    user: &User,
    kept_decks: usize,
    new_decks: usize,
    new_cards: &[&ArchivedCard],
    new_reviews: &[(Uuid, &ArchivedReview)],
) -> laravel::Result<()> {
    if kept_decks.saturating_add(new_decks) as u64 > MOST_DECKS {
        return Err(over(
            Limit::Decks,
            format!("A learner may have up to {MOST_DECKS} decks, and this archive would make {kept_decks} into more."),
        ));
    }

    let bytes = new_cards
        .iter()
        .map(|card| {
            let html = card
                .html
                .as_ref()
                .filter(|_| card.kind == CardKind::Custom)
                .map_or(0, String::len);

            card.front
                .trim()
                .len()
                .saturating_add(card.back.trim().len())
                .saturating_add(html) as u64
        })
        .fold(0u64, u64::saturating_add);

    cards::check_room_for(user.id, new_cards.len() as u64, bytes).await?;

    if let Some(most) = limits::of(user.id).await?.most_reviews_per_day.map(NonZeroU64::get) {
        let mut per_day: HashMap<laravel::time::civil::Date, u64> = HashMap::new();

        for (_, review) in new_reviews {
            let day = review
                .reviewed_at
                .to_zoned_datetime(laravel::time::tz::TimeZone::UTC)
                .date();
            let count = per_day.entry(day).or_default();
            *count = count.saturating_add(1);

            if *count > most {
                return Err(over(
                    Limit::ReviewsPerDay,
                    format!("A learner may record up to {most} reviews a day, and this archive has more on {day}."),
                ));
            }
        }
    }

    Ok(())
}

/// Works the card's schedule out from all its reviews, oldest first, as if each had been
/// recorded when it happened.
async fn reschedule(user: &User, card_id: u64) -> laravel::Result<()> {
    let reviews = Review::query()
        .filter(Review::card_id.eq(card_id) & Review::user_id.eq(user.id))
        .order_by(Review::reviewed_at)
        .order_by(Review::id)
        .get()
        .await?;

    let mut memory: Option<Memory> = None;
    let mut last: Option<(Timestamp, f64)> = None;
    let mut reps = 0i32;
    let mut lapses = 0i32;

    for mut review in reviews {
        let Some(grade) = Grade::from_number(review.grade) else {
            continue;
        };
        let elapsed_days = last.map_or(0.0, |(at, _)| {
            review.reviewed_at.duration_since(at).as_secs_f64().max(0.0) / SECONDS_PER_DAY
        });
        let outcome = scheduling::schedule(memory, elapsed_days, grade)?;

        if memory.is_some() && grade == Grade::Again {
            lapses = lapses.saturating_add(1);
        }
        reps = reps.saturating_add(1);

        update!(review {
            elapsed_days,
            scheduled_days: outcome.interval_days,
            stability: outcome.memory.stability,
            difficulty: outcome.memory.difficulty,
            retrievability: outcome.retrievability,
        })
        .await?;

        memory = Some(outcome.memory);
        last = Some((review.reviewed_at, outcome.interval_days));
    }

    let (Some(memory), Some((last_reviewed_at, interval_days))) = (memory, last) else {
        return Ok(());
    };
    let due_at = last_reviewed_at
        .checked_add(SignedDuration::from_secs_f64(interval_days * SECONDS_PER_DAY))
        .map_err(|error| laravel::Error::msg(format!("the next review date is out of range: {error}")))?;

    let state = CardState::query()
        .filter(CardState::card_id.eq(card_id))
        .lock_for_update()
        .first()
        .await?;
    let mut state = match state {
        Some(state) => state,
        None => {
            create!(CardState {
                card_id,
                user_id: user.id,
                due_at,
            })
            .await?
        }
    };

    update!(state {
        due_at,
        stability: memory.stability,
        difficulty: memory.difficulty,
        stability_fast: memory.stability_fast,
        reps,
        lapses,
        last_reviewed_at,
    })
    .await?;

    Ok(())
}
