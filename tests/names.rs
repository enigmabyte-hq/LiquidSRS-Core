//! Property-based tests of the names learners give decks and topics, against the rule as the
//! tools state it: trimmed, at least one character, at most 120.

mod common;

use app::support::names::{Name, NameError};
use laravel::testing::prelude::*;
use proptest::prelude::*;

use common::{call, learner, refused, samples, try_call};

/// Text of one-, two- and three-byte letters around the limit, with space around it or alone.
fn text() -> impl Strategy<Value = String> {
    let letter = prop::sample::select(vec!['a', 'é', '語', ' ']);
    let length = prop_oneof![0usize..4, 117usize..124];
    let padding = prop::sample::select(vec!["", " ", "\t ", "\n"]);

    (letter, length, padding.clone(), padding)
        .prop_map(|(letter, length, before, after)| format!("{before}{}{after}", letter.to_string().repeat(length)))
}

fn expected(text: &str) -> Result<&str, NameError> {
    let trimmed = text.trim();

    match trimmed.chars().count() {
        0 => Err(NameError::Empty),
        1..=120 => Ok(trimmed),
        _ => Err(NameError::TooLong),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn a_name_is_its_text_trimmed_when_one_to_120_characters(text in text()) {
        let name = Name::new(&text);

        prop_assert_eq!(name.as_ref().map(Name::as_str).map_err(|error| *error), expected(&text));
    }

    /// Making a name from a name changes nothing, so a name read back from a deck is still one.
    #[test]
    fn a_name_stays_the_same_when_made_again(text in text()) {
        if let Ok(name) = Name::new(&text) {
            prop_assert_eq!(Name::new(name.as_str()), Ok(name.clone()));
            prop_assert_eq!(name.to_string(), name.as_str());
        }
    }
}

#[test]
fn a_refused_name_says_what_a_name_must_be() {
    assert_eq!(NameError::Empty.to_string(), "A name can't be empty.");
    assert_eq!(NameError::TooLong.to_string(), "A name may be up to 120 characters.");
}

/// `create_cards` takes a deck name exactly when it is a name, and files the cards under the
/// trimmed name, so two spellings that trim alike are one deck.
#[laravel::test]
async fn cards_go_into_a_deck_exactly_when_its_name_is_a_name(app: Application) {
    let (_, token) = learner().await;
    let mut decks = std::collections::BTreeSet::new();

    for text in samples(text()) {
        let result = try_call(
            &app,
            &token,
            "create_cards",
            json!({ "deck": text, "cards": [{ "front": "Q" }] }),
        )
        .await;

        match expected(&text) {
            Ok(name) => {
                assert!(!refused(&result), "{text:?}: {result}");
                assert_eq!(result["structuredContent"]["deck"]["name"], name);
                decks.insert(name.to_owned());
            }
            Err(_) => assert!(refused(&result), "{text:?}: {result}"),
        }

        let listed = call(&app, &token, "list_decks", json!({})).await;
        let listed: std::collections::BTreeSet<String> = listed["decks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|deck| deck["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(listed, decks);
    }
}
