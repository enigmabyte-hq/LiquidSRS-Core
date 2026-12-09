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
        rendered.push_str(&text[cursor..deletion.start]);
        rendered.push_str(&replace(&deletion));
        cursor = deletion.end;
    }

    rendered.push_str(&text[cursor..]);
    rendered
}

fn deletions(text: &str) -> Vec<Deletion> {
    let mut deletions = Vec::new();
    let mut cursor = 0;

    while let Some(offset) = text[cursor..].find("{{c") {
        let start = cursor + offset;
        let Some(length) = text[start..].find("}}") else {
            break;
        };
        let end = start + length + 2;
        cursor = end;

        let body = &text[start + 3..end - 2];
        let Some((index, rest)) = body.split_once("::") else {
            continue;
        };
        let Ok(index) = index.parse::<u32>() else {
            continue;
        };
        let (answer, hint) = match rest.split_once("::") {
            Some((answer, hint)) => (answer, Some(hint.to_owned())),
            None => (rest, None),
        };

        deletions.push(Deletion {
            index,
            start,
            end,
            answer: answer.to_owned(),
            hint,
        });
    }

    deletions
}

#[cfg(test)]
mod tests {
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
}
