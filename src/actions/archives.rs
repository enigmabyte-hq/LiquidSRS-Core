//! A learner's archive: every deck, its cards and each card's reviews, in one file another
//! LiquidSRS server can import. Decks, cards and reviews keep their uids, so importing an archive
//! again adds only what is new, and a card's schedule is worked out again from all its reviews.
//!
//! An archive also lists the uids of what the learner deleted, and when each deck and card last
//! changed, so that two servers that import each other's archives end up the same: a delete wins,
//! and otherwise the later change does.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::num::NonZeroU64;

use laravel::db;
use laravel::model::{create, update};
use laravel::str::Uuid;
use laravel::time::{SignedDuration, Timestamp, Unit};
use serde::{Deserialize, Serialize};

use crate::actions::cards::{self, LONGEST_HTML, LONGEST_TEXT};
use crate::actions::decks::{LONGEST_DESCRIPTION, MOST_DECKS};
use crate::actions::origins;
use crate::actions::refusals::{Limit, over, refuse};
use crate::models::{Card, CardKind, CardSource, CardState, Deck, DeletedRecord, Review, User};
use crate::support::names::Name;
use crate::support::scheduling::{self, Grade, Memory};
use crate::support::{cloze, counts, limits, storage};

/// The archive format this version writes and reads.
pub const FORMAT: u32 = 1;
pub const MOST_REVIEWS_PER_CARD: usize = 1_000;
pub const MOST_DELETED: usize = 500_000;
/// How far ahead of this server's clock a time in an archive may be, for servers whose clocks
/// differ a little.
const CLOCK_SKEW: SignedDuration = SignedDuration::from_hours(1);
/// The earliest time an archive may give a review or a change: the start of 1970.
const EARLIEST: Timestamp = Timestamp::UNIX_EPOCH;

const SECONDS_PER_DAY: f64 = 86_400.0;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Archive {
    pub liquidsrs_archive: u32,
    pub decks: Vec<ArchivedDeck>,
    /// The uids of decks and cards the learner deleted.
    #[serde(default)]
    pub deleted: Vec<Uuid>,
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
    #[serde(default)]
    pub updated_at: Option<Timestamp>,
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
    #[serde(default)]
    pub updated_at: Option<Timestamp>,
    /// What wrote the card's sides, when the server that exported it knew.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<ArchivedOrigin>,
}

/// The Core version and commit that wrote a card, and the model and client an assistant reported.
/// Empty text means unknown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ArchivedOrigin {
    pub core_version: String,
    #[serde(default)]
    pub core_commit: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub client: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ArchivedReview {
    pub uid: Uuid,
    pub grade: Grade,
    pub reviewed_at: Timestamp,
}

/// How many decks, cards and reviews an import added, how many decks and cards it changed to a
/// later version, and how many it deleted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Imported {
    pub decks: usize,
    pub cards: usize,
    pub reviews: usize,
    #[serde(default)]
    pub updated: usize,
    #[serde(default)]
    pub deleted: usize,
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

    let kept = uids_of(&decks, &cards);
    let origins = origins::archived(user.id).await?;
    let mut cards_of: HashMap<u64, Vec<ArchivedCard>> = HashMap::new();

    for card in cards {
        cards_of.entry(card.deck_id).or_default().push(ArchivedCard {
            uid: card.uid,
            kind: card.kind,
            reviews: reviews_of.remove(&card.id).unwrap_or_default(),
            updated_at: Some(card.updated_at),
            origin: card.origin_id.and_then(|id| origins.get(&id).cloned()),
            front: card.front,
            back: card.back,
            html: card.html,
            cloze_index: card.cloze_index,
        });
    }

    let deleted = DeletedRecord::query()
        .filter(DeletedRecord::user_id.eq(user.id))
        .order_by(DeletedRecord::id)
        .get()
        .await?
        .into_iter()
        .map(|record| record.uid)
        .filter(|uid| !kept.contains(uid))
        .collect();

    Ok(Archive {
        liquidsrs_archive: FORMAT,
        deleted,
        decks: decks
            .into_iter()
            .map(|deck| ArchivedDeck {
                uid: deck.uid,
                cards: cards_of.remove(&deck.id).unwrap_or_default(),
                updated_at: Some(deck.updated_at),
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
    if archive.deleted.len() > MOST_DELETED {
        return Err(format!(
            "An archive may list up to {MOST_DELETED} deleted decks and cards."
        ));
    }

    let latest = now.checked_add(CLOCK_SKEW).unwrap_or(now);
    let in_future = |at: Option<Timestamp>| at.is_some_and(|at| at > latest);
    let too_early = |at: Option<Timestamp>| at.is_some_and(|at| at < EARLIEST);

    let mut names = HashSet::new();
    let mut uids = HashSet::new();

    for deck in &archive.decks {
        let name =
            Name::new(&deck.name).map_err(|error| format!("The deck \"{}\" can't be imported. {error}", deck.name))?;

        if !names.insert(name.as_str().to_owned()) {
            return Err(format!("The archive has two decks named \"{name}\"."));
        }
        if deck.name.contains('\0') || deck.description.as_deref().is_some_and(|text| text.contains('\0')) {
            return Err(format!("The deck \"{name}\" has a character that can't be stored."));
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
        if in_future(deck.updated_at) {
            return Err("A deck in the archive was changed in the future.".to_owned());
        }
        if too_early(deck.updated_at) {
            return Err("A deck in the archive was changed before 1970.".to_owned());
        }

        for card in &deck.cards {
            check_card(card)?;

            if !uids.insert(card.uid) {
                return Err(format!("The archive uses the uid {} twice.", card.uid));
            }
            if in_future(card.updated_at) {
                return Err("A card in the archive was changed in the future.".to_owned());
            }
            if too_early(card.updated_at) {
                return Err("A card in the archive was changed before 1970.".to_owned());
            }

            for review in &card.reviews {
                if review.reviewed_at > latest {
                    return Err("A review in the archive is dated in the future.".to_owned());
                }
                if review.reviewed_at < EARLIEST {
                    return Err("A review in the archive is dated before 1970.".to_owned());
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
    if !cards::storable(&card.front, &card.back, card.html.as_deref()) {
        return Err(cards::UNSTORABLE.to_owned());
    }
    if let Some(problem) = card.origin.as_ref().and_then(origins::problem) {
        return Err(problem.to_owned());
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

/// Brings the learner's decks, cards and reviews up to date with `archive`.
///
/// What the archive lists as deleted is deleted here too, and nothing deleted here comes back. A
/// deck is matched by uid, then by name; a card or review by uid. What the learner doesn't have
/// yet is added, and a deck or card the archive changed later than this server did takes the
/// archive's version. Every card that gains a review has its schedule worked out again from all
/// of its reviews, in the order they happened.
pub async fn import(user: &User, archive: &Archive) -> laravel::Result<Imported> {
    let now = laravel::now().timestamp();

    check(archive, now).map_err(refuse)?;

    // On the heap, since its state is large for a thread's stack.
    Box::pin(db::transaction(async |_| {
        counts::hold(user.id).await?;
        storage::check_room(user.id).await?;

        let mut imported = Imported::default();
        let remembered: HashSet<Uuid> = DeletedRecord::query()
            .filter(DeletedRecord::user_id.eq(user.id))
            .get()
            .await?
            .into_iter()
            .map(|record| record.uid)
            .collect();
        let deleted = deleted_in(archive);

        check_room_for_deleted(user, &remembered, &deleted).await?;

        let mut decks = Deck::query().filter(Deck::user_id.eq(user.id)).get().await?;
        let cards = Card::query().filter(Card::user_id.eq(user.id)).get().await?;
        let kept = uids_of(&decks, &cards);
        let mut gone: HashSet<Uuid> = remembered.into_iter().filter(|uid| !kept.contains(uid)).collect();
        let still_listed: HashSet<Uuid> = archive
            .decks
            .iter()
            .flat_map(|deck| &deck.cards)
            .map(|card| card.uid)
            .collect();
        let (count, emptying) = delete_listed(user, &deleted, &still_listed, decks, cards).await?;
        imported.deleted = count;
        gone.extend(deleted);

        decks = Deck::query().filter(Deck::user_id.eq(user.id)).get().await?;
        decks.retain(|deck| !emptying.contains(&deck.id));
        let cards = Card::query().filter(Card::user_id.eq(user.id)).get().await?;
        let reviews = Review::query().filter(Review::user_id.eq(user.id)).get().await?;

        let deck_by_uid: HashMap<Uuid, &Deck> = decks.iter().map(|deck| (deck.uid, deck)).collect();
        let deck_by_name: HashMap<&str, &Deck> = decks.iter().map(|deck| (deck.name.as_str(), deck)).collect();
        let card_by_uid: HashMap<Uuid, &Card> = cards.iter().map(|card| (card.uid, card)).collect();
        let known_reviews: HashSet<Uuid> = reviews.iter().map(|review| review.uid).collect();

        let is_homeless = |card: &Card| emptying.contains(&card.deck_id);
        // Each server deleted the deck the other one put these cards in, so they get a new one.
        let reopened: HashSet<Uuid> = archive
            .decks
            .iter()
            .filter(|deck| gone.contains(&deck.uid))
            .filter(|deck| {
                let mut here = deck.cards.iter().filter_map(|card| card_by_uid.get(&card.uid));
                here.any(|card| is_homeless(card))
            })
            .map(|deck| deck.uid)
            .collect();
        let wanted_decks: Vec<&ArchivedDeck> = archive
            .decks
            .iter()
            .filter(|deck| !gone.contains(&deck.uid) || reopened.contains(&deck.uid))
            .collect();
        let wanted: HashSet<Uuid> = wanted_decks.iter().map(|deck| deck.uid).collect();
        // A deck matches one here of the same name only when the archive doesn't list that one by
        // its own uid: two servers that each made "Spanish" have one deck, but a deck renamed on one
        // server and made again under its old name there stays two.
        let same_name = |deck: &ArchivedDeck| {
            deck_by_name
                .get(deck.name.trim())
                .filter(|here| !wanted.contains(&here.uid))
                .copied()
        };
        let new_decks = wanted_decks
            .iter()
            .filter(|deck| {
                if reopened.contains(&deck.uid) {
                    !deck_by_name.contains_key(deck.name.trim())
                } else {
                    !deck_by_uid.contains_key(&deck.uid) && same_name(deck).is_none()
                }
            })
            .count();
        let new_cards: Vec<&ArchivedCard> = wanted_decks
            .iter()
            .flat_map(|deck| &deck.cards)
            .filter(|card| !gone.contains(&card.uid) && !card_by_uid.contains_key(&card.uid))
            .collect();
        // A card that is here keeps up with its reviews and edits there, even when they came with a
        // deck this server no longer has.
        let new_reviews: Vec<(Uuid, &ArchivedReview)> = archive
            .decks
            .iter()
            .flat_map(|deck| deck.cards.iter().map(move |card| (deck, card)))
            .filter(|(deck, card)| {
                !gone.contains(&card.uid) && (wanted.contains(&deck.uid) || card_by_uid.contains_key(&card.uid))
            })
            .map(|(_, card)| card)
            .flat_map(|card| card.reviews.iter().map(move |review| (card.uid, review)))
            .filter(|(_, review)| !known_reviews.contains(&review.uid))
            .collect();

        check_room(user, decks.len(), new_decks, &new_cards).await?;
        check_room_for_reviews(user, &cards, &reviews, &new_reviews).await?;

        let mut card_ids: HashMap<Uuid, u64> = cards.iter().map(|card| (card.uid, card.id)).collect();
        let mut rescheduled = BTreeSet::new();

        let mut names: HashMap<String, u64> = decks.iter().map(|deck| (deck.name.clone(), deck.id)).collect();
        let mut deck_ids: HashMap<Uuid, u64> = HashMap::new();

        for archived in &wanted_decks {
            let Some(deck) = deck_by_uid.get(&archived.uid) else {
                continue;
            };
            if is_later(archived.updated_at, deck.updated_at) && update_deck(deck, archived, &mut names).await? {
                imported.updated = imported.updated.saturating_add(1);
            }
            deck_ids.insert(archived.uid, deck.id);
        }

        for archived in &wanted_decks {
            if deck_ids.contains_key(&archived.uid) {
                continue;
            }
            let reopens = reopened.contains(&archived.uid);
            if reopens && let Some(&deck_id) = names.get(archived.name.trim()) {
                deck_ids.insert(archived.uid, deck_id);
                continue;
            }
            let deck_id = match same_name(archived) {
                Some(deck) => {
                    adopt_uid(deck, archived.uid.min(deck.uid)).await?;
                    if is_later(archived.updated_at, deck.updated_at) && update_deck(deck, archived, &mut names).await?
                    {
                        imported.updated = imported.updated.saturating_add(1);
                    }

                    deck.id
                }
                None => {
                    imported.decks = imported.decks.saturating_add(1);
                    let name = free_name(archived.name.trim(), &names);

                    let made = create!(Deck {
                        user_id: user.id,
                        name: name.as_str(),
                        description: description_of(archived),
                        uid: if reopens { laravel::str::uuid7() } else { archived.uid },
                    })
                    .await?;
                    keep_time(Table::Decks, made.id, archived.updated_at).await?;
                    names.insert(name, made.id);

                    made.id
                }
            };
            deck_ids.insert(archived.uid, deck_id);
        }

        let mut origin_ids = HashMap::new();

        for archived in &archive.decks {
            for card in &archived.cards {
                if gone.contains(&card.uid) {
                    continue;
                }
                if let Some(existing) = card_by_uid.get(&card.uid) {
                    let homeless = is_homeless(existing);
                    let deck_id = deck_ids.get(&archived.uid).copied().unwrap_or(existing.deck_id);
                    let updated = is_later(card.updated_at, existing.updated_at)
                        && update_card(user, existing, deck_id, card, &mut origin_ids).await?;
                    if homeless && !updated {
                        rehome(existing, deck_id).await?;
                    }
                    if homeless || updated {
                        imported.updated = imported.updated.saturating_add(1);
                    }
                    continue;
                }
                let Some(&deck_id) = deck_ids.get(&archived.uid) else {
                    continue;
                };
                imported.cards = imported.cards.saturating_add(1);
                let origin_id = origin_of(user, card, &mut origin_ids).await?;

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
                    origin_id,
                })
                .await?;

                create!(CardState {
                    card_id: made.id,
                    user_id: user.id,
                    due_at: now,
                })
                .await?;
                keep_time(Table::Cards, made.id, card.updated_at).await?;

                card_ids.insert(card.uid, made.id);
            }
        }

        for (card_uid, review) in new_reviews {
            let Some(&card_id) = card_ids.get(&card_uid) else {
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
        for deck_id in emptying {
            crate::actions::decks::delete(user, deck_id).await?;
        }

        Ok(imported)
    }))
    .await
}

fn description_of(deck: &ArchivedDeck) -> Option<String> {
    deck.description
        .as_deref()
        .map(str::trim)
        .filter(|description| !description.is_empty())
        .map(str::to_owned)
}

/// Whether the archive changed it after this server did. An archive from before changes were
/// dated changes nothing.
fn is_later(archived: Option<Timestamp>, here: Timestamp) -> bool {
    archived.is_some_and(|archived| archived.round(Unit::Microsecond).is_ok_and(|archived| archived > here))
}

enum Table {
    Decks,
    Cards,
}

/// Keeps the time the archive says a row changed, so that a later change elsewhere still wins.
async fn keep_time(table: Table, id: u64, updated_at: Option<Timestamp>) -> laravel::Result<()> {
    let Some(updated_at) = updated_at else {
        return Ok(());
    };
    let updated_at = updated_at.round(Unit::Microsecond)?;

    match table {
        Table::Decks => {
            db::query!("UPDATE decks SET updated_at = {updated_at} WHERE id = {id}")
                .statement()
                .await?
        }
        Table::Cards => {
            db::query!("UPDATE cards SET updated_at = {updated_at} WHERE id = {id}")
                .statement()
                .await?
        }
    };

    Ok(())
}

/// Two servers that each made a deck of the same name keep the smaller of its two uids, so that
/// both end up calling it the same.
async fn adopt_uid(deck: &Deck, uid: Uuid) -> laravel::Result<()> {
    let mut deck = deck.clone();
    let updated_at = deck.updated_at;
    update!(deck { uid: uid }).await?;

    keep_time(Table::Decks, deck.id, Some(updated_at)).await
}

/// Takes the archive's name and description for a deck. A name another deck has here is left.
async fn update_deck(deck: &Deck, archived: &ArchivedDeck, names: &mut HashMap<String, u64>) -> laravel::Result<bool> {
    let name = archived.name.trim();
    let description = description_of(archived);

    if names.get(name).is_some_and(|id| *id != deck.id) {
        return Ok(false);
    }
    if deck.name == name && deck.description == description {
        return Ok(false);
    }

    let mut deck = deck.clone();
    names.retain(|_, id| *id != deck.id);
    names.insert(name.to_owned(), deck.id);
    update!(deck {
        name: name,
        description: description,
    })
    .await?;
    keep_time(Table::Decks, deck.id, archived.updated_at).await?;

    Ok(true)
}

/// `name`, or when a deck here already has it, the first of "name (2)", "name (3)" and so on that
/// none has, shortened to fit.
fn free_name(name: &str, names: &HashMap<String, u64>) -> String {
    if !names.contains_key(name) {
        return name.to_owned();
    }

    // Of this many numbers, one must be free.
    (2..names.len().saturating_add(3))
        .map(|n| {
            let suffix = format!(" ({n})");
            let room = Name::LONGEST.saturating_sub(suffix.chars().count());
            format!("{}{suffix}", name.chars().take(room).collect::<String>().trim_end())
        })
        .find(|candidate| !names.contains_key(candidate))
        .unwrap_or_else(|| name.to_owned())
}

/// Takes the archive's sides for a card of the same kind, when they fit the learner's room.
/// Brings a card to its later version: its sides, and the deck it is in.
async fn update_card(
    user: &User,
    card: &Card,
    deck_id: u64,
    archived: &ArchivedCard,
    origin_ids: &mut HashMap<ArchivedOrigin, u64>,
) -> laravel::Result<bool> {
    let front = archived.front.trim();
    let back = archived.back.trim();
    let html = archived.html.clone().filter(|_| card.kind == CardKind::Custom);

    if archived.kind != card.kind || archived.cloze_index != card.cloze_index {
        return Ok(false);
    }
    if card.front == front && card.back == back && card.html == html {
        if card.deck_id == deck_id {
            return Ok(false);
        }
        let mut card = card.clone();
        update!(card { deck_id: deck_id }).await?;
        keep_time(Table::Cards, card.id, archived.updated_at).await?;

        return Ok(true);
    }

    let size = |front: &str, back: &str, html: Option<&String>| {
        front
            .len()
            .saturating_add(back.len())
            .saturating_add(html.map_or(0, String::len)) as u64
    };
    let growth = size(front, back, html.as_ref()).saturating_sub(size(&card.front, &card.back, card.html.as_ref()));

    cards::check_room_for(user.id, 0, growth).await?;
    let origin_id = origin_of(user, archived, origin_ids).await?;

    let mut card = card.clone();
    update!(card {
        deck_id: deck_id,
        front: front,
        back: back,
        html: html,
        origin_id: origin_id,
    })
    .await?;
    keep_time(Table::Cards, card.id, archived.updated_at).await?;

    Ok(true)
}

/// The learner's origin row for what wrote an archived card, or none when the archive doesn't say.
async fn origin_of(
    user: &User,
    card: &ArchivedCard,
    origin_ids: &mut HashMap<ArchivedOrigin, u64>,
) -> laravel::Result<Option<u64>> {
    let Some(origin) = &card.origin else {
        return Ok(None);
    };
    if let Some(&id) = origin_ids.get(origin) {
        return Ok(Some(id));
    }
    let id = origins::imported(user.id, origin).await?;
    origin_ids.insert(origin.clone(), id);

    Ok(Some(id))
}

fn uids_of(decks: &[Deck], cards: &[Card]) -> HashSet<Uuid> {
    let decks = decks.iter().map(|deck| deck.uid);

    decks.chain(cards.iter().map(|card| card.uid)).collect()
}

/// What the archive says was deleted. One from an earlier version can list a card and say it was
/// deleted at once, and what the archive still lists wasn't.
fn deleted_in(archive: &Archive) -> Vec<Uuid> {
    let listed: HashSet<Uuid> = archive
        .decks
        .iter()
        .flat_map(|deck| std::iter::once(deck.uid).chain(deck.cards.iter().map(|card| card.uid)))
        .collect();

    archive
        .deleted
        .iter()
        .filter(|uid| !listed.contains(uid))
        .copied()
        .collect()
}

/// Deletes the learner's decks and cards with these uids, and remembers each uid. Says how many
/// decks and cards there were, and which of the decks still hold a card in `still_listed`: the
/// other server took it out before it deleted the deck. The import finds those cards their new
/// deck and then deletes the old one.
async fn delete_listed(
    user: &User,
    uids: &[Uuid],
    still_listed: &HashSet<Uuid>,
    decks: Vec<Deck>,
    cards: Vec<Card>,
) -> laravel::Result<(usize, HashSet<u64>)> {
    let mut emptying = HashSet::new();
    let mut deleted = 0usize;

    if uids.is_empty() {
        return Ok((deleted, emptying));
    }

    let listed: HashSet<Uuid> = uids.iter().copied().collect();
    let mut cards_in: HashMap<u64, Vec<Card>> = HashMap::new();
    let mut going = Vec::new();

    for card in cards {
        cards_in.entry(card.deck_id).or_default().push(card);
    }
    for mut deck in decks.into_iter().filter(|deck| listed.contains(&deck.uid)) {
        deleted = deleted.saturating_add(1);
        let (moved, left): (Vec<Card>, Vec<Card>) = cards_in
            .remove(&deck.id)
            .unwrap_or_default()
            .into_iter()
            .partition(|card| still_listed.contains(&card.uid));

        if moved.is_empty() {
            crate::actions::decks::delete(user, deck.id).await?;
            continue;
        }
        going.extend(left);
        // Another deck may take its name before it is deleted.
        let aside = deck.uid.to_string();
        update!(deck { name: aside }).await?;
        emptying.insert(deck.id);
    }
    going.extend(
        cards_in
            .into_values()
            .flatten()
            .filter(|card| listed.contains(&card.uid)),
    );

    for card in going {
        deleted = deleted.saturating_add(1);
        cards::delete(user, card.id).await?;
    }

    remember_deleted(user.id, uids).await?;

    Ok((deleted, emptying))
}

/// Puts a card in another deck without dating the change, so that the later edit still wins.
async fn rehome(card: &Card, deck_id: u64) -> laravel::Result<()> {
    let mut card = card.clone();
    let updated_at = card.updated_at;
    update!(card { deck_id: deck_id }).await?;

    keep_time(Table::Cards, card.id, Some(updated_at)).await
}

/// Remembers that the learner deleted these decks or cards.
pub(crate) async fn remember_deleted(user_id: u64, uids: &[Uuid]) -> laravel::Result<()> {
    if uids.is_empty() {
        return Ok(());
    }

    let listed = serde_json::to_string(uids)?;

    db::query!(
        "INSERT INTO deleted_records (user_id, uid, deleted_at)
         SELECT {user_id}, listed.uid::uuid, now() FROM json_array_elements_text({listed}::json) AS listed (uid)
         ON CONFLICT (user_id, uid) DO NOTHING"
    )
    .statement()
    .await?;

    Ok(())
}

async fn check_room(
    user: &User,
    kept_decks: usize,
    new_decks: usize,
    new_cards: &[&ArchivedCard],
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

    cards::check_room_for(user.id, new_cards.len() as u64, bytes).await
}

/// Refuses deletes that would have the learner remember more of them than they may. Listing
/// none they don't already remember is never refused.
async fn check_room_for_deleted(user: &User, remembered: &HashSet<Uuid>, listed: &[Uuid]) -> laravel::Result<()> {
    let new: HashSet<&Uuid> = listed.iter().filter(|uid| !remembered.contains(uid)).collect();

    if new.is_empty() {
        return Ok(());
    }

    if let Some(most) = limits::of(user.id).await?.most_deleted_per_learner.map(NonZeroU64::get)
        && (remembered.len().saturating_add(new.len()) as u64) > most
    {
        return Err(over(
            Limit::Deleted,
            format!("A learner may have up to {most} deleted decks and cards remembered, and this archive lists more."),
        ));
    }

    Ok(())
}

/// Refuses reviews that, with the ones the learner already has, would give the learner more than
/// they may keep, a card more than [`MOST_REVIEWS_PER_CARD`], or a day more than the learner may
/// record in one.
async fn check_room_for_reviews(
    user: &User,
    cards: &[Card],
    kept: &[Review],
    new_reviews: &[(Uuid, &ArchivedReview)],
) -> laravel::Result<()> {
    if new_reviews.is_empty() {
        return Ok(());
    }

    let uid_of: HashMap<u64, Uuid> = cards.iter().map(|card| (card.id, card.uid)).collect();
    let mut per_card: HashMap<Uuid, usize> = HashMap::new();

    for review in kept {
        if let Some(uid) = uid_of.get(&review.card_id) {
            let count = per_card.entry(*uid).or_default();
            *count = count.saturating_add(1);
        }
    }
    for (card_uid, _) in new_reviews {
        let count = per_card.entry(*card_uid).or_default();
        *count = count.saturating_add(1);

        if *count > MOST_REVIEWS_PER_CARD {
            return Err(refuse(format!(
                "A card may have up to {MOST_REVIEWS_PER_CARD} reviews, and this archive would give one more."
            )));
        }
    }

    let limits = limits::of(user.id).await?;

    if let Some(most) = limits.most_reviews_per_learner.map(NonZeroU64::get)
        && (kept.len().saturating_add(new_reviews.len()) as u64) > most
    {
        return Err(over(
            Limit::Reviews,
            format!(
                "A learner may keep up to {most} reviews, and this archive would make {} into more.",
                kept.len()
            ),
        ));
    }

    if let Some(most) = limits.most_reviews_per_day.map(NonZeroU64::get) {
        let day_of = |at: Timestamp| at.to_zoned_datetime(laravel::time::tz::TimeZone::UTC).date();
        let mut per_day: HashMap<laravel::time::civil::Date, u64> = HashMap::new();

        for review in kept {
            let count = per_day.entry(day_of(review.reviewed_at)).or_default();
            *count = count.saturating_add(1);
        }
        for (_, review) in new_reviews {
            let day = day_of(review.reviewed_at);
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
