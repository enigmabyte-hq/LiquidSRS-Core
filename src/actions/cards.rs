use std::num::NonZeroU64;

use laravel::db;
use laravel::model::{create, update as save};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::actions::archives;
use crate::actions::origins::{self, Maker};
use crate::actions::refusals::{Limit, over, refuse};
use crate::models::{Card, CardKind, CardSource, CardState, Deck, User};
use crate::support::{cloze, counts, limits, storage};

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
pub struct NewCard {
    /// basic by default. reverse is studied in both directions. cloze hides {{c1::deletions}} in
    /// `front`. custom renders `html` in a sandbox.
    #[serde(default)]
    pub kind: CardKind,
    /// The question, or the cloze text.
    pub front: String,
    /// The answer. Optional extra context for cloze cards.
    #[serde(default)]
    pub back: String,
    /// For custom cards only: self-contained HTML or SVG with inline styles. It runs sandboxed
    /// with no network access, so embed images as data URIs. Elements with the class `answer`
    /// appear only after the answer is revealed.
    #[serde(default)]
    pub html: Option<String>,
}

pub const LONGEST_TEXT: usize = 10_000;
pub const LONGEST_HTML: usize = 100_000;
/// A cloze note becomes one card per deletion, each holding the whole text.
pub const MOST_DELETIONS_PER_NOTE: usize = 50;
pub const MOST_CARDS_PER_BATCH: usize = 1_000;
pub const LONGEST_SEARCH: usize = 500;
pub const MOST_CARDS_PER_SEARCH: u64 = 50;

pub(crate) const UNSTORABLE: &str = "A card has a character that can't be stored.";

/// Whether the database can store these sides of a card: its text columns take no NUL.
pub(crate) fn storable(front: &str, back: &str, html: Option<&str>) -> bool {
    ![Some(front), Some(back), html]
        .into_iter()
        .flatten()
        .any(|text| text.contains('\0'))
}

/// Says what is wrong with the first note that can't be saved, whichever surface it came from.
pub fn check(notes: &[NewCard]) -> Result<(), String> {
    for note in notes {
        if note.front.trim().is_empty() {
            return Err("Every card needs a front.".to_owned());
        }
        if !storable(&note.front, &note.back, note.html.as_deref()) {
            return Err(UNSTORABLE.to_owned());
        }
        if note.kind == CardKind::Reverse && note.back.trim().is_empty() {
            return Err(
                "A reverse card needs a back, because it is also studied back to front. Make it a basic card instead."
                    .to_owned(),
            );
        }
        if note.front.chars().count() > LONGEST_TEXT || note.back.chars().count() > LONGEST_TEXT {
            return Err(format!(
                "A card's front and back may each be up to {LONGEST_TEXT} characters."
            ));
        }
        if note.html.as_ref().is_some_and(|html| html.len() > LONGEST_HTML) {
            return Err(format!("A custom card's HTML may be up to {LONGEST_HTML} bytes."));
        }
        if note.kind == CardKind::Cloze && cloze::indexes(note.front.trim()).len() > MOST_DELETIONS_PER_NOTE {
            return Err(format!(
                "A cloze card may have up to {MOST_DELETIONS_PER_NOTE} deletions. Split it into several cards."
            ));
        }
    }

    check_batch(notes)
}

/// Notes that passed [`check`]. Only [`checked`] makes one, and [`create`] takes nothing else:
///
/// ```compile_fail
/// use app::actions::cards::{CheckedNotes, NewCard};
///
/// let unchecked = CheckedNotes(vec![NewCard::default()]);
/// ```
#[derive(Clone, Debug)]
pub struct CheckedNotes(Vec<NewCard>);

impl CheckedNotes {
    /// How many cards the notes become.
    pub fn cards(&self) -> usize {
        self.0.iter().map(cards_made).sum()
    }
}

/// The notes, once [`check`] finds nothing wrong with them.
pub fn checked(notes: Vec<NewCard>) -> Result<CheckedNotes, String> {
    check(&notes)?;

    Ok(CheckedNotes(notes))
}

/// One note may become several cards: a reverse note is studied in both directions and a cloze
/// note once per deletion.
pub async fn create(deck: &Deck, notes: CheckedNotes, source: CardSource) -> laravel::Result<Vec<Card>> {
    create_by(deck, notes, source, &Maker::default()).await
}

/// Like [`create`], stamping the cards with what `maker` reported.
pub(crate) async fn create_by(
    deck: &Deck,
    notes: CheckedNotes,
    source: CardSource,
    maker: &Maker,
) -> laravel::Result<Vec<Card>> {
    let drafts: Vec<Draft> = notes.0.into_iter().flat_map(expand).collect();

    counts::hold(deck.user_id).await?;
    check_room(deck, &drafts).await?;

    db::transaction(async |_| {
        let origin_id = origins::stamp(deck.user_id, maker).await?;
        let mut cards = Vec::new();

        for draft in drafts {
            let card = create!(Card {
                deck_id: deck.id,
                user_id: deck.user_id,
                kind: draft.kind,
                front: draft.front,
                back: draft.back,
                html: draft.html,
                cloze_index: draft.cloze_index,
                source,
                origin_id: Some(origin_id),
            })
            .await?;

            create!(CardState {
                card_id: card.id,
                user_id: card.user_id,
                due_at: laravel::now(),
            })
            .await?;

            cards.push(card);
        }

        Ok(cards)
    })
    .await
}

fn check_batch(notes: &[NewCard]) -> Result<(), String> {
    let cards: usize = notes.iter().map(cards_made).sum();

    if cards > MOST_CARDS_PER_BATCH {
        return Err(format!(
            "These notes would make {cards} cards, and one batch may make up to {MOST_CARDS_PER_BATCH}. \
Send fewer notes."
        ));
    }

    Ok(())
}

async fn check_room(deck: &Deck, drafts: &[Draft]) -> laravel::Result<()> {
    let adding = drafts.iter().map(Draft::bytes).fold(0u64, u64::saturating_add);

    check_room_for(deck.user_id, drafts.len() as u64, adding).await
}

/// Refuses `making` more cards holding `adding` more bytes when the learner has no room for them.
/// Making none or adding none is never refused, so a learner already past a limit, as after it was
/// lowered, can still change what they have without growing it. A card always holds some bytes, so
/// making cards always adds some.
pub(crate) async fn check_room_for(user_id: u64, making: u64, adding: u64) -> laravel::Result<()> {
    let limits = limits::of(user_id).await?;

    if adding > 0 {
        storage::check_room(user_id).await?;
    }

    if let Some(most) = limits
        .most_cards_per_learner
        .map(NonZeroU64::get)
        .filter(|_| making > 0)
    {
        let kept = Card::query().filter(Card::user_id.eq(user_id)).count().await?;

        if kept.saturating_add(making) > most {
            return Err(over(
                Limit::Cards,
                format!("This account may keep up to {most} cards and has {kept}, so these {making} won't fit."),
            ));
        }
    }

    if let Some(most) = limits
        .most_card_bytes_per_learner
        .map(NonZeroU64::get)
        .filter(|_| adding > 0)
    {
        let kept = bytes_kept(user_id).await?;

        if kept.saturating_add(adding) > most {
            return Err(over(
                Limit::CardBytes,
                format!(
                    "This account's cards may hold up to {most} bytes and hold {kept}, so these {adding} bytes won't fit."
                ),
            ));
        }
    }

    Ok(())
}

async fn bytes_kept(user_id: u64) -> laravel::Result<u64> {
    let bytes = db::query!(
        "SELECT COALESCE(SUM(octet_length(front) + octet_length(back) + COALESCE(octet_length(html), 0)), 0)::int8
         FROM cards WHERE user_id = {user_id}"
    )
    .scalar::<i64>()
    .await?;

    Ok(bytes.unwrap_or(0).unsigned_abs())
}

pub fn cards_made(note: &NewCard) -> usize {
    match note.kind {
        CardKind::Reverse => 2,
        CardKind::Cloze => cloze::indexes(note.front.trim()).len().max(1),
        CardKind::Basic | CardKind::Custom => 1,
    }
}

struct Draft {
    kind: CardKind,
    front: String,
    back: String,
    html: Option<String>,
    cloze_index: Option<i32>,
}

impl Draft {
    fn bytes(&self) -> u64 {
        [
            self.front.len(),
            self.back.len(),
            self.html.as_ref().map_or(0, String::len),
        ]
        .into_iter()
        .fold(0u64, |bytes, length| bytes.saturating_add(length as u64))
    }
}

fn expand(note: NewCard) -> Vec<Draft> {
    let front = note.front.trim().to_owned();
    let back = note.back.trim().to_owned();
    let html = note.html.filter(|html| !html.trim().is_empty());
    let basic = |front: String, back: String| Draft {
        kind: CardKind::Basic,
        front,
        back,
        html: None,
        cloze_index: None,
    };

    match note.kind {
        CardKind::Basic => vec![basic(front, back)],
        CardKind::Reverse => vec![
            basic(front.clone(), back.clone()),
            Draft {
                kind: CardKind::Reverse,
                front: back,
                back: front,
                html: None,
                cloze_index: None,
            },
        ],
        CardKind::Cloze => {
            let indexes = cloze::indexes(&front);

            if indexes.is_empty() {
                return vec![basic(front, back)];
            }

            indexes
                .into_iter()
                .map(|index| Draft {
                    kind: CardKind::Cloze,
                    front: front.clone(),
                    back: back.clone(),
                    html: None,
                    cloze_index: Some(index),
                })
                .collect()
        }
        CardKind::Custom if html.is_some() => {
            vec![Draft {
                kind: CardKind::Custom,
                front,
                back,
                html,
                cloze_index: None,
            }]
        }
        CardKind::Custom => vec![basic(front, back)],
    }
}

/// The learner's cards whose front or back contains `text`, newest first, in one deck when one is
/// given. `limit` is kept between one and [`MOST_CARDS_PER_SEARCH`].
pub async fn search(user: &User, text: &str, deck: Option<&Deck>, limit: u64) -> laravel::Result<Vec<Card>> {
    let text = text.trim();

    if text.is_empty() {
        return Err(refuse("Say what to search for."));
    }
    if text.chars().count() > LONGEST_SEARCH {
        return Err(refuse(format!("A search may be up to {LONGEST_SEARCH} characters.")));
    }

    let mut query = Card::query()
        .filter(Card::user_id.eq(user.id))
        .filter(Card::front.contains(text) | Card::back.contains(text))
        .order_by(Card::id.desc())
        .limit(limit.clamp(1, MOST_CARDS_PER_SEARCH));

    if let Some(deck) = deck {
        query = query.filter(Card::deck_id.eq(deck.id));
    }

    query.get().await
}

/// Delete one of the learner's cards with its reviews. Says whether there was such a card. The
/// card's uid is kept, so that the delete reaches the servers the learner syncs with.
pub async fn delete(user: &User, card_id: u64) -> laravel::Result<bool> {
    db::transaction(async |_| {
        let Some(card) = Card::query()
            .filter(Card::id.eq(card_id) & Card::user_id.eq(user.id))
            .first()
            .await?
        else {
            return Ok(false);
        };

        Card::query().filter(Card::id.eq(card.id)).delete().await?;
        archives::remember_deleted(user.id, &[card.uid]).await?;

        Ok(true)
    })
    .await
}

/// Move one of the learner's cards into another of their decks. It keeps its schedule and
/// history. Says whether both the card and the deck were theirs.
pub async fn move_to(user: &User, card_id: u64, deck_id: u64) -> laravel::Result<bool> {
    db::transaction(async |_| {
        let deck = Deck::first_where(Deck::id.eq(deck_id) & Deck::user_id.eq(user.id)).await?;
        let card = Card::query()
            .filter(Card::id.eq(card_id) & Card::user_id.eq(user.id))
            .first()
            .await?;
        let (Some(deck), Some(mut card)) = (deck, card) else {
            return Ok(false);
        };

        save!(card { deck_id: deck.id }).await?;

        Ok(true)
    })
    .await
}

/// New sides for a card. The card keeps its kind and its schedule.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
pub struct CardEdit {
    pub front: String,
    #[serde(default)]
    pub back: String,
    /// For custom cards only.
    #[serde(default)]
    pub html: Option<String>,
}

/// Says what is wrong with `edit` for `card`.
pub fn check_edit(card: &Card, edit: &CardEdit) -> Result<(), String> {
    let front = edit.front.trim();
    let back = edit.back.trim();
    let html = edit.html.as_deref().filter(|html| !html.trim().is_empty());

    if front.is_empty() {
        return Err("Every card needs a front.".to_owned());
    }
    if !storable(front, back, html) {
        return Err(UNSTORABLE.to_owned());
    }
    if front.chars().count() > LONGEST_TEXT || back.chars().count() > LONGEST_TEXT {
        return Err(format!(
            "A card's front and back may each be up to {LONGEST_TEXT} characters."
        ));
    }

    match card.kind {
        CardKind::Reverse if back.is_empty() => Err("A reverse card needs a back.".to_owned()),
        CardKind::Cloze
            if !card
                .cloze_index
                .is_some_and(|index| cloze::indexes(front).contains(&index)) =>
        {
            Err(format!(
                "This card practises deletion c{}, so the front must still have it.",
                card.cloze_index.unwrap_or(1)
            ))
        }
        CardKind::Custom if html.is_none() => Err("A custom card needs its HTML.".to_owned()),
        CardKind::Custom if html.is_some_and(|html| html.len() > LONGEST_HTML) => {
            Err(format!("A custom card's HTML may be up to {LONGEST_HTML} bytes."))
        }
        CardKind::Custom => Ok(()),
        _ if html.is_some() => Err("Only a custom card has HTML.".to_owned()),
        _ => Ok(()),
    }
}

/// Change the sides of one of the learner's cards. Returns `None` for a card that isn't theirs.
pub async fn update(user: &User, card_id: u64, edit: &CardEdit) -> laravel::Result<Option<Card>> {
    update_by(user, card_id, edit, &Maker::default()).await
}

/// Like [`update`], stamping the card with what `maker` reported.
pub(crate) async fn update_by(
    user: &User,
    card_id: u64,
    edit: &CardEdit,
    maker: &Maker,
) -> laravel::Result<Option<Card>> {
    db::transaction(async |_| {
        counts::hold(user.id).await?;

        let Some(mut card) = Card::query()
            .filter(Card::id.eq(card_id) & Card::user_id.eq(user.id))
            .lock_for_update()
            .first()
            .await?
        else {
            return Ok(None);
        };

        check_edit(&card, edit).map_err(refuse)?;

        let html = edit
            .html
            .as_deref()
            .map(str::trim)
            // `check_edit` refused HTML on any other kind of card.
            .filter(|html| !html.is_empty())
            .map(str::to_owned);
        let draft = Draft {
            kind: card.kind,
            front: edit.front.trim().to_owned(),
            back: edit.back.trim().to_owned(),
            html,
            cloze_index: card.cloze_index,
        };
        let before = Draft {
            kind: card.kind,
            front: card.front.clone(),
            back: card.back.clone(),
            html: card.html.clone(),
            cloze_index: card.cloze_index,
        }
        .bytes();
        let growth = draft.bytes().saturating_sub(before);

        check_room_for(user.id, 0, growth).await?;
        let origin_id = origins::stamp(user.id, maker).await?;

        save!(card {
            front: draft.front,
            back: draft.back,
            html: draft.html,
            origin_id: Some(origin_id),
        })
        .await?;

        Ok(Some(card))
    })
    .await
}
