//! Anki-style cloze deletions: `The capital of France is {{c1::Paris::city}}.`

#[derive(Debug, PartialEq, Eq)]
struct Deletion {
    index: u32,
    start: usize,
    end: usize,
    answer: String,
    hint: Option<String>,
}

pub fn indexes(text: &str) -> Vec<u32> {
    let mut indexes: Vec<u32> = deletions(text).iter().map(|deletion| deletion.index).collect();
    indexes.sort_unstable();
    indexes.dedup();
    indexes
}

/// The text with the chosen deletion hidden and every other deletion shown.
pub fn question(text: &str, index: u32) -> String {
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
        let Ok(index) = index.parse::<u32>() else {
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

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const TEXT: &str = "{{c1::Paris::city}} is the capital of {{c2::France}}.";

    #[test]
    fn each_distinct_index_becomes_a_card() {
        assert_eq!(indexes(TEXT), vec![1, 2]);
        assert_eq!(indexes("No deletions here."), Vec::<u32>::new());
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

    /// Plain text, or a deletion with its index, answer and maybe a hint.
    #[derive(Clone, Debug)]
    enum Part {
        Plain(String),
        Deletion(u32, String, Option<String>),
    }

    fn part() -> impl Strategy<Value = Part> {
        prop_oneof![
            // Colons and digits that look like part of a deletion but aren't one.
            "[a-z .:1-3]{0,8}".prop_map(Part::Plain),
            (1u32..=4, "[a-z ]{1,6}", prop::option::of("[a-z]{1,4}"))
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
            let mut expected_indexes: Vec<u32> = parts
                .iter()
                .filter_map(|part| match part {
                    Part::Deletion(index, ..) => Some(*index),
                    Part::Plain(_) => None,
                })
                .collect();
            expected_indexes.sort_unstable();
            expected_indexes.dedup();

            let shown = |hidden: Option<u32>| -> String {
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
        fn any_text_parses(text in "([a-z:1-3 ]|\\{\\{c|\\}\\}){0,24}") {
            let found = deletions(&text);
            let mut cursor = 0;

            for deletion in &found {
                prop_assert!(cursor <= deletion.start && deletion.start < deletion.end && deletion.end <= text.len());
                prop_assert!(text[deletion.start..deletion.end].starts_with("{{c"));
                prop_assert!(text[deletion.start..deletion.end].ends_with("}}"));
                cursor = deletion.end;
            }
        }
    }
}
