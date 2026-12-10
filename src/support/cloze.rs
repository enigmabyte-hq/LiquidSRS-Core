//! Anki-style cloze deletions: `The capital of France is {{c1::Paris::city}}.`
//!
//! A deletion is numbered in digits from 1 up to the largest number a card stores. Anything else
//! between the braces stays in the text as it was written.

#[derive(Debug, PartialEq, Eq)]
struct Deletion {
    index: i32,
    start: usize,
    end: usize,
    answer: String,
    hint: Option<String>,
}

pub fn indexes(text: &str) -> Vec<i32> {
    let mut indexes: Vec<i32> = deletions(text).iter().map(|deletion| deletion.index).collect();
    indexes.sort_unstable();
    indexes.dedup();
    indexes
}

/// The text with the chosen deletion hidden and every other deletion shown.
pub fn question(text: &str, index: i32) -> String {
    render(text, |deletion| {
        if deletion.index == index {
            format!("[{}]", deletion.hint.as_deref().unwrap_or("..."))
        } else {
            deletion.answer.clone()
        }
    })
}

pub fn answer(text: &str) -> String {
    render(text, |deletion| deletion.answer.clone())
}

fn render(text: &str, replace: impl Fn(&Deletion) -> String) -> String {
    let mut rendered = String::with_capacity(text.len());
    let mut cursor = 0;

    for deletion in deletions(text) {
        rendered.push_str(text.get(cursor..deletion.start).unwrap_or_default());
        rendered.push_str(&replace(&deletion));
        cursor = deletion.end;
    }

    rendered.push_str(text.get(cursor..).unwrap_or_default());
    rendered
}

fn deletions(text: &str) -> Vec<Deletion> {
    let mut deletions = Vec::new();
    let mut rest = text;

    let position = |rest: &str| text.len().saturating_sub(rest.len());

    // Each pass cuts `rest` past the `{{c` it found, so it always shrinks and the loop always ends,
    // whatever the positions work out to.
    while let Some((before, opened)) = rest.split_once("{{c") {
        let start = position(rest).saturating_add(before.len());

        let Some((body, closed)) = opened.split_once("}}") else {
            break;
        };
        rest = closed;

        let Some((index, rest_of_body)) = body.split_once("::") else {
            continue;
        };
        let Some(index) = number(index) else {
            continue;
        };
        let (answer, hint) = match rest_of_body.split_once("::") {
            Some((answer, hint)) => (answer, Some(hint.to_owned())),
            None => (rest_of_body, None),
        };

        deletions.push(Deletion {
            index,
            start,
            end: position(rest),
            answer: answer.to_owned(),
            hint,
        });
    }

    deletions
}

fn number(digits: &str) -> Option<i32> {
    let written_in_digits = digits.bytes().all(|byte| byte.is_ascii_digit());

    digits.parse().ok().filter(|number| written_in_digits && *number >= 1)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const TEXT: &str = "{{c1::Paris::city}} is the capital of {{c2::France}}.";

    #[test]
    fn each_distinct_index_becomes_a_card() {
        assert_eq!(indexes(TEXT), vec![1, 2]);
        assert_eq!(indexes("No deletions here."), Vec::<i32>::new());
    }

    #[test]
    fn the_question_hides_only_the_chosen_deletion() {
        assert_eq!(question(TEXT, 1), "[city] is the capital of France.");
        assert_eq!(question(TEXT, 2), "Paris is the capital of [...].");
    }

    #[test]
    fn the_answer_shows_everything() {
        assert_eq!(answer(TEXT), "Paris is the capital of France.");
    }

    #[test]
    fn deletions_are_numbered_from_one() {
        let text = "{{c0::Zero}} comes before {{c1::one}}.";

        assert_eq!(indexes(text), vec![1]);
        assert_eq!(question(text, 1), "{{c0::Zero}} comes before [...].");
        assert_eq!(answer(text), "{{c0::Zero}} comes before one.");
        assert!(indexes("{{c0::Zero}}").is_empty());
    }

    #[test]
    fn a_number_is_digits_up_to_the_largest_a_card_stores() {
        assert_eq!(indexes("{{c2147483647::last}}"), vec![2_147_483_647]);
        assert_eq!(question("{{c2147483647::last}}", 2_147_483_647), "[...]");

        for text in [
            "{{c2147483648::x}}",
            "{{c4294967295::x}}",
            "{{c99999999999999999999::x}}",
            "{{c+1::x}}",
            "{{c-1::x}}",
            "{{c1 ::x}}",
            "{{c::x}}",
        ] {
            assert!(indexes(text).is_empty(), "{text}");
            assert_eq!(answer(text), text);
        }
    }

    /// Plain text, or a deletion with its index, answer and maybe a hint.
    #[derive(Clone, Debug)]
    enum Part {
        Plain(String),
        Deletion(i32, String, Option<String>),
    }

    fn part() -> impl Strategy<Value = Part> {
        prop_oneof![
            // Colons and digits that look like part of a deletion but aren't one.
            "[a-z .:1-3]{0,8}".prop_map(Part::Plain),
            (1i32..=4, "[a-z ]{1,6}", prop::option::of("[a-z]{1,4}"))
                .prop_map(|(index, answer, hint)| Part::Deletion(index, answer, hint)),
        ]
    }

    fn text_of(parts: &[Part]) -> String {
        parts
            .iter()
            .map(|part| match part {
                Part::Plain(text) => text.clone(),
                Part::Deletion(index, answer, None) => format!("{{{{c{index}::{answer}}}}}"),
                Part::Deletion(index, answer, Some(hint)) => format!("{{{{c{index}::{answer}::{hint}}}}}"),
            })
            .collect()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        /// The answer shows every deletion's answer in place, and each question hides only the
        /// deletions with its index, behind the hint or `...`.
        #[test]
        fn rendering_agrees_with_the_parts(parts in prop::collection::vec(part(), 0..8)) {
            let text = text_of(&parts);
            let mut expected_indexes: Vec<i32> = parts
                .iter()
                .filter_map(|part| match part {
                    Part::Deletion(index, ..) => Some(*index),
                    Part::Plain(_) => None,
                })
                .collect();
            expected_indexes.sort_unstable();
            expected_indexes.dedup();

            let shown = |hidden: Option<i32>| -> String {
                parts
                    .iter()
                    .map(|part| match part {
                        Part::Plain(text) => text.clone(),
                        Part::Deletion(index, _, hint) if Some(*index) == hidden => {
                            format!("[{}]", hint.as_deref().unwrap_or("..."))
                        }
                        Part::Deletion(_, answer, _) => answer.clone(),
                    })
                    .collect()
            };

            prop_assert_eq!(indexes(&text), expected_indexes.clone());
            prop_assert_eq!(answer(&text), shown(None));
            for index in expected_indexes {
                prop_assert_eq!(question(&text, index), shown(Some(index)));
            }
        }

        /// Any text at all parses without panicking, and every deletion found lies inside it, in order.
        #[test]
        fn any_text_parses(text in "([a-z:0-9+ -]|\\{\\{c|\\}\\}){0,24}") {
            let found = deletions(&text);
            let mut cursor = 0;

            for deletion in &found {
                prop_assert!(cursor <= deletion.start && deletion.start < deletion.end && deletion.end <= text.len());
                prop_assert!(text[deletion.start..deletion.end].starts_with("{{c"));
                prop_assert!(text[deletion.start..deletion.end].ends_with("}}"));
                cursor = deletion.end;
            }
        }

        /// Whatever number a deletion is written with, each card made from the text hides
        /// something: its question differs from the answer.
        #[test]
        fn every_card_hides_a_deletion(
            numbers in prop::collection::vec(
                prop_oneof![
                    "[0-9]{1,12}",
                    "[+-][0-9]{1,3}",
                    Just("2147483647".to_owned()),
                    Just("2147483648".to_owned()),
                    Just("4294967295".to_owned()),
                    Just("4294967296".to_owned()),
                ],
                1..5,
            ),
        ) {
            let text: String = numbers.iter().map(|number| format!("{{{{c{number}::word}}}} and ")).collect();
            let shown = answer(&text);

            for index in indexes(&text) {
                prop_assert!(index >= 1);
                prop_assert_ne!(question(&text, index), shown.clone());
            }

            let counted = numbers
                .iter()
                .filter(|number| number.bytes().all(|byte| byte.is_ascii_digit()))
                .filter_map(|number| number.parse::<i32>().ok())
                .filter(|number| *number >= 1)
                .collect::<std::collections::BTreeSet<_>>();
            prop_assert_eq!(indexes(&text).len(), counted.len());
        }
    }
}
