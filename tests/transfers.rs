//! Property-based tests of CSV import and export against an oracle of the documented format:
//! `front,back[,kind]` rows, an optional header row, and one card per side or cloze deletion.

mod common;

use app::actions::cards::{self, NewCard};
use app::actions::{decks, transfers};
use app::models::CardSource;
use app::models::User;
use app::support::names::Name;
use laravel::testing::prelude::*;
use proptest::prelude::*;

use common::samples;

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

#[derive(Clone, Debug)]
struct Row {
    front: String,
    back: String,
    kind: Option<&'static str>,
    /// How many different deletions a cloze front holds.
    deletions: usize,
}

/// Text with the characters CSV has to quote, and space around it that import trims.
fn field() -> impl Strategy<Value = String> {
    prop_oneof![
        4 => "[a-z]{1,6}([ ,\"][a-z]{1,6}){0,2}",
        1 => Just(String::new()),
        1 => Just("front".to_owned()),
        1 => Just("Front".to_owned()),
    ]
}

fn row() -> impl Strategy<Value = Row> {
    let kind = prop::sample::select(vec![
        None,
        Some("basic"),
        Some("reverse"),
        Some("Reverse"),
        Some("cloze"),
        Some("CLOZE"),
        Some("other"),
    ]);

    (field(), field(), kind, 0usize..=3, any::<bool>()).prop_map(|(front, back, kind, deletions, padded)| {
        let is_cloze = kind.is_some_and(|kind| kind.eq_ignore_ascii_case("cloze"));
        let deletions = if is_cloze && !front.is_empty() { deletions } else { 0 };
        let mut front: String = front;

        for index in 1..=deletions {
            front.push_str(&format!(" {{{{c{index}::part {index}}}}}"));
        }
        if padded && !front.is_empty() {
            front = format!("  {front} ");
        }

        Row {
            front,
            back,
            kind,
            deletions,
        }
    })
}

fn csv_of(rows: &[Row]) -> String {
    let mut writer = csv::WriterBuilder::new().flexible(true).from_writer(Vec::new());

    for row in rows {
        match row.kind {
            Some(kind) => writer.write_record([row.front.as_str(), row.back.as_str(), kind]),
            None => writer.write_record([row.front.as_str(), row.back.as_str()]),
        }
        .unwrap();
    }

    String::from_utf8(writer.into_inner().unwrap()).unwrap()
}

/// The cards each row should become, as export writes them: `[front, back, kind]`, or `None`
/// when a reverse row has no back, which refuses the whole file.
fn expected_cards(rows: &[Row]) -> Option<Vec<[String; 3]>> {
    let mut cards = Vec::new();

    for (line, row) in rows.iter().enumerate() {
        let front = row.front.trim().to_owned();
        let back = row.back.trim().to_owned();
        let card = |front: &str, back: &str, kind: &str| [front.to_owned(), back.to_owned(), kind.to_owned()];

        if front.is_empty() || (line == 0 && front.eq_ignore_ascii_case("front")) {
            continue;
        }

        match row.kind.map(str::to_ascii_lowercase).as_deref() {
            Some("reverse") if back.is_empty() => return None,
            Some("reverse") => {
                cards.push(card(&front, &back, "basic"));
                cards.push(card(&back, &front, "reverse"));
            }
            Some("cloze") if row.deletions > 0 => {
                cards.extend((0..row.deletions).map(|_| card(&front, &back, "cloze")));
            }
            _ => cards.push(card(&front, &back, "basic")),
        }
    }

    Some(cards)
}

fn exported_rows(csv: &str) -> Vec<[String; 3]> {
    csv::Reader::from_reader(csv.as_bytes())
        .records()
        .map(|record| {
            let record = record.unwrap();
            [0, 1, 2].map(|column| record[column].to_owned())
        })
        .collect()
}

#[laravel::test]
async fn import_and_export_agree_with_the_format(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let rows = prop::collection::vec(row(), 0..8);

    for (case, rows) in samples(rows).enumerate() {
        let deck = decks::find_or_create(&user, &name(&format!("Import {case}")))
            .await
            .unwrap();
        let csv = csv_of(&rows);
        let expected = expected_cards(&rows);

        let imported = transfers::import_csv(&deck, &csv).await;
        let Some(expected) = expected else {
            assert_eq!(imported.unwrap_err().status(), 422, "{rows:#?}\n{csv}");
            assert_eq!(transfers::export_csv(&deck).await.unwrap(), "front,back,kind\n");
            continue;
        };
        assert_eq!(imported.unwrap(), expected.len(), "{rows:#?}\n{csv}");

        let exported = transfers::export_csv(&deck).await.unwrap();
        assert!(exported.starts_with("front,back,kind\n"), "{exported}");
        assert_eq!(exported_rows(&exported), expected, "{rows:#?}\n{csv}");
    }
}

/// Exporting a deck and importing the file into an empty deck gives the same cards back, apart
/// from each reverse card, which comes back as a reverse note with both sides, and each cloze card,
/// which comes back once per deletion. A side left empty doesn't come back.
#[laravel::test]
async fn an_exported_deck_imports_back(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let rows = prop::collection::vec(row(), 1..8);

    for (case, rows) in samples(rows).enumerate() {
        let original = decks::find_or_create(&user, &name(&format!("Original {case}")))
            .await
            .unwrap();
        let copy = decks::find_or_create(&user, &name(&format!("Copy {case}")))
            .await
            .unwrap();

        if expected_cards(&rows).is_none() {
            continue;
        }

        transfers::import_csv(&original, &csv_of(&rows)).await.unwrap();
        let exported = transfers::export_csv(&original).await.unwrap();
        transfers::import_csv(&copy, &exported).await.unwrap();

        let originals = exported_rows(&exported);
        let copies = exported_rows(&transfers::export_csv(&copy).await.unwrap());
        let expected: Vec<[String; 3]> = originals
            .iter()
            .filter(|card| !card[0].is_empty())
            .flat_map(|card| match card[2].as_str() {
                "reverse" => vec![
                    [card[0].clone(), card[1].clone(), "basic".to_owned()],
                    [card[1].clone(), card[0].clone(), "reverse".to_owned()],
                ],
                "cloze" => vec![card.clone(); card[0].matches("{{c").count()],
                _ => vec![card.clone()],
            })
            .collect();

        assert_eq!(copies, expected, "{rows:#?}");
    }
}

#[laravel::test]
async fn a_row_that_breaks_the_card_rules_stops_the_whole_import(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let deck = decks::find_or_create(&user, &name("Too long")).await.unwrap();
    let csv = format!("ok,fine\n{},back\n", "x".repeat(10_001));

    let error = transfers::import_csv(&deck, &csv).await.unwrap_err();

    assert_eq!(error.status(), 422);
    assert_eq!(transfers::export_csv(&deck).await.unwrap(), "front,back,kind\n");
}

/// A cell that starts with a formula character is exported behind a `'` and imported without it.
#[laravel::test]
async fn cells_starting_with_formula_characters_round_trip(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let deck = decks::find_or_create(&user, &name("Formulas")).await.unwrap();
    let copy = decks::find_or_create(&user, &name("Copy")).await.unwrap();

    transfers::import_csv(&deck, "=1+1,+1\n@home,-ing\nplain,'quoted\n")
        .await
        .unwrap();
    let exported = transfers::export_csv(&deck).await.unwrap();

    assert_eq!(
        exported_rows(&exported),
        [
            ["'=1+1", "'+1", "basic"],
            ["'@home", "'-ing", "basic"],
            ["plain", "'quoted", "basic"],
        ]
        .map(|row| row.map(str::to_owned))
    );

    transfers::import_csv(&copy, &exported).await.unwrap();

    assert_eq!(transfers::export_csv(&copy).await.unwrap(), exported);
}

/// Text that starts with apostrophes, a formula character, both or neither.
fn cell() -> impl Strategy<Value = String> {
    "'{0,3}[=+@-]?[a-z]{1,5}"
}

/// Whatever a card's sides start with, exporting its deck and importing the file gives a card
/// with the same sides.
#[laravel::test]
async fn sides_come_back_as_they_were_stored(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let sides = prop::collection::vec((cell(), cell()), 1..6);

    for (case, sides) in samples(sides).enumerate() {
        let original = decks::find_or_create(&user, &name(&format!("Stored {case}")))
            .await
            .unwrap();
        let copy = decks::find_or_create(&user, &name(&format!("Read back {case}")))
            .await
            .unwrap();
        let notes = sides
            .iter()
            .map(|(front, back)| NewCard {
                front: front.clone(),
                back: back.clone(),
                ..NewCard::default()
            })
            .collect();

        cards::create(&original, cards::checked(notes).unwrap(), CardSource::Web)
            .await
            .unwrap();
        let exported = transfers::export_csv(&original).await.unwrap();
        transfers::import_csv(&copy, &exported).await.unwrap();

        let read_back: Vec<(String, String)> = transfers::export_json(&copy)
            .await
            .unwrap()
            .cards
            .into_iter()
            .map(|card| (card.front, card.back))
            .collect();

        assert_eq!(read_back, sides, "{exported}");
    }
}
