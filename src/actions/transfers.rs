use std::borrow::Cow;

use serde::Serialize;

use crate::actions::cards::{self, NewCard};
use crate::models::{Card, CardKind, CardSource, Deck};

/// Import `front,back[,kind]` rows. A header row naming those columns is skipped.
pub async fn import_csv(deck: &Deck, csv: &str) -> laravel::Result<usize> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .trim(csv::Trim::All)
        .from_reader(csv.as_bytes());
    let mut notes = Vec::new();

    for (line, record) in reader.records().enumerate() {
        let record = record.map_err(|error| laravel::Error::new(422, error))?;
        let front = record.get(0).unwrap_or_default();
        let back = record.get(1).unwrap_or_default();

        if front.is_empty() || (line == 0 && front.eq_ignore_ascii_case("front")) {
            continue;
        }

        notes.push(NewCard {
            kind: kind(record.get(2)),
            front: from_spreadsheet(front).to_owned(),
            back: from_spreadsheet(back).to_owned(),
            html: None,
        });
    }

    let notes = cards::checked(notes).map_err(|message| laravel::abort_with(422, message))?;

    Ok(cards::create(deck, notes, CardSource::Import).await?.len())
}

fn kind(column: Option<&str>) -> CardKind {
    match column.map(str::to_ascii_lowercase).as_deref() {
        Some("reverse") => CardKind::Reverse,
        Some("cloze") => CardKind::Cloze,
        _ => CardKind::Basic,
    }
}

pub async fn export_csv(deck: &Deck) -> laravel::Result<String> {
    let mut writer = csv::Writer::from_writer(Vec::new());
    let failed = |error: csv::Error| laravel::Error::msg(error.to_string());

    writer.write_record(["front", "back", "kind"]).map_err(failed)?;

    for card in cards_of(deck).await? {
        let kind = serde_json::to_value(card.kind)?;

        writer
            .write_record([
                &for_spreadsheet(&card.front),
                &for_spreadsheet(&card.back),
                kind.as_str().unwrap_or("basic"),
            ])
            .map_err(failed)?;
    }

    let bytes = writer
        .into_inner()
        .map_err(|error| laravel::Error::msg(error.to_string()))?;

    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// A cell that starts with one of these is written behind a `'`, which spreadsheets should show as text.
const FORMULA_STARTS: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];

fn for_spreadsheet(text: &str) -> Cow<'_, str> {
    if text.starts_with(FORMULA_STARTS) {
        Cow::Owned(format!("'{text}"))
    } else {
        Cow::Borrowed(text)
    }
}

fn from_spreadsheet(text: &str) -> &str {
    match text.strip_prefix('\'') {
        Some(rest) if rest.starts_with(FORMULA_STARTS) => rest,
        _ => text,
    }
}

#[derive(Serialize)]
pub struct DeckExport {
    pub name: String,
    pub description: Option<String>,
    pub cards: Vec<CardExport>,
}

#[derive(Serialize)]
pub struct CardExport {
    pub kind: CardKind,
    pub front: String,
    pub back: String,
    pub html: Option<String>,
    pub cloze_index: Option<i32>,
}

pub async fn export_json(deck: &Deck) -> laravel::Result<DeckExport> {
    let cards = cards_of(deck)
        .await?
        .into_iter()
        .map(|card| CardExport {
            kind: card.kind,
            front: card.front,
            back: card.back,
            html: card.html,
            cloze_index: card.cloze_index,
        })
        .collect();

    Ok(DeckExport {
        name: deck.name.clone(),
        description: deck.description.clone(),
        cards,
    })
}

async fn cards_of(deck: &Deck) -> laravel::Result<Vec<Card>> {
    deck.cards().order_by(Card::id).get().await
}
