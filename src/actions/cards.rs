use laravel::db;
use laravel::model::create;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::models::{Card, CardKind, CardSource, CardState, Deck};
use crate::support::cloze;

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
    /// with no network access, so embed images as data URIs. Give elements that should appear
    /// only after the answer is revealed the class `answer`.
    #[serde(default)]
    pub html: Option<String>,
}

pub const LONGEST_TEXT: usize = 10_000;
pub const LONGEST_HTML: usize = 100_000;

/// Says what is wrong with the first note that can't be saved, whichever surface it came from.
pub fn check(notes: &[NewCard]) -> Result<(), String> {
    for note in notes {
        if note.front.trim().is_empty() {
            return Err("Every card needs a front.".to_owned());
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
    }

    Ok(())
}

/// One note may become several cards: a reverse note is studied in both directions and a cloze
/// note once per deletion.
pub async fn create(deck: &Deck, notes: Vec<NewCard>, source: CardSource) -> laravel::Result<Vec<Card>> {
    db::transaction(async |_| {
        let mut cards = Vec::new();

        for note in notes {
            for draft in expand(note) {
                let card = create!(Card {
                    deck_id: deck.id,
                    user_id: deck.user_id,
                    kind: draft.kind,
                    front: draft.front,
                    back: draft.back,
                    html: draft.html,
                    cloze_index: draft.cloze_index,
                    source,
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
        }

        Ok(cards)
    })
    .await
}

struct Draft {
    kind: CardKind,
    front: String,
    back: String,
    html: Option<String>,
    cloze_index: Option<i32>,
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
                    cloze_index: i32::try_from(index).ok(),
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
