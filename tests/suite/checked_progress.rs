//! What `tutor::checked` and `RequestId::new` take, with each input pushed to just inside and
//! just past its limit. No server is involved: the actions take only what these let through.

use app::actions::cards::{LONGEST_TEXT, NewCard};
use app::actions::reviews::RequestId;
use app::actions::tutor::{self, MOST_AREAS, MOST_CONCEPTS_PER_SUBSKILL, Progress, TutorCard};
use app::models::{Elsewhere, SubskillEntry};
use app::support::names::Name;
use proptest::prelude::*;

fn text(length: usize, letter: char) -> String {
    std::iter::repeat_n(letter, length).collect()
}

/// Letters of one, two and three bytes, so a limit in characters can't pass for one in bytes.
fn letter() -> impl Strategy<Value = char> {
    prop::sample::select(vec!['a', 'é', '語'])
}

/// A length at, just under or just over `limit`, and whether it is within it.
fn around(limit: usize) -> impl Strategy<Value = (usize, bool)> {
    prop_oneof![
        Just((limit.saturating_sub(1), true)),
        Just((limit, true)),
        Just((limit.saturating_add(1), false)),
    ]
}

/// How many subskills one may need first.
const MOST_REQUIRED: usize = 10;

fn subskill(name: String) -> SubskillEntry {
    SubskillEntry {
        name,
        level: 2,
        ..SubskillEntry::default()
    }
}

fn card(front: String) -> TutorCard {
    TutorCard {
        card: NewCard {
            front,
            back: "back".to_owned(),
            ..NewCard::default()
        },
        subskill: None,
        level: None,
    }
}

#[test]
fn progress_within_every_limit_is_taken_and_keeps_its_trimmed_topic() {
    let progress = Progress {
        subskills: vec![subskill("Ownership".to_owned())],
        areas: Some(vec!["Programming".to_owned()]),
        cards: vec![card("What moves a value?".to_owned())],
        ..Progress::default()
    };

    let checked = tutor::checked("  Rust  ", progress).unwrap();

    assert_eq!(checked.topic().as_str(), "Rust");
}

/// Every input at its limit, all at once: the random test below pushes one at a time and may not
/// land on each limit exactly.
fn at_every_limit() -> Progress {
    let name = || text(Name::LONGEST, '語');
    let mut entry = subskill(name());
    entry.concept = Some(name());
    entry.concepts = Some(
        (0..MOST_CONCEPTS_PER_SUBSKILL)
            .map(|index| format!("concept {index}"))
            .collect(),
    );
    entry.notes = Some(text(LONGEST_TEXT, '語'));
    entry.parent = Some(name());
    entry.requires = Some((0..MOST_REQUIRED).map(|index| format!("part {index}")).collect());
    entry.requires_elsewhere = Some(
        (0..MOST_REQUIRED)
            .map(|index| Elsewhere {
                topic: name(),
                subskill: format!("part {index}"),
            })
            .collect(),
    );

    Progress {
        subskills: vec![entry],
        notes: Some(text(LONGEST_TEXT, '語')),
        areas: Some((0..MOST_AREAS).map(|index| format!("area {index}")).collect()),
        cards: vec![card(text(LONGEST_TEXT, '語'))],
        ..Progress::default()
    }
}

#[test]
fn progress_at_every_limit_is_taken_and_one_more_of_anything_is_not() {
    let topic = text(Name::LONGEST, '語');
    assert!(tutor::checked(&topic, at_every_limit()).is_ok());

    let one_more: [fn(&mut Progress); 5] = [
        |progress| progress.areas.as_mut().unwrap().push("one more".to_owned()),
        |progress| {
            progress.subskills[0]
                .concepts
                .as_mut()
                .unwrap()
                .push("one more".to_owned())
        },
        |progress| {
            progress.subskills[0]
                .requires
                .as_mut()
                .unwrap()
                .push("one more".to_owned())
        },
        |progress| {
            progress.subskills[0]
                .requires_elsewhere
                .as_mut()
                .unwrap()
                .push(Elsewhere {
                    topic: "Other".to_owned(),
                    subskill: "one more".to_owned(),
                });
        },
        |progress| progress.notes.as_mut().unwrap().push('a'),
    ];
    for (index, add) in one_more.iter().enumerate() {
        let mut progress = at_every_limit();
        add(&mut progress);

        assert!(tutor::checked(&topic, progress).is_err(), "addition {index}");
    }
}

#[test]
fn a_topic_and_every_subskill_need_a_name() {
    assert!(tutor::checked("   ", Progress::default()).is_err());

    let unnamed = Progress {
        subskills: vec![subskill("  ".to_owned())],
        ..Progress::default()
    };
    assert!(tutor::checked("Rust", unnamed).is_err());
}

#[test]
fn a_prerequisite_elsewhere_names_its_topic_and_its_subskill() {
    for (topic, other) in [("", "Moves"), ("Rust", " "), ("Rust", "Moves")] {
        let mut entry = subskill("Ownership".to_owned());
        entry.requires_elsewhere = Some(vec![Elsewhere {
            topic: topic.to_owned(),
            subskill: other.to_owned(),
        }]);
        let progress = Progress {
            subskills: vec![entry],
            ..Progress::default()
        };

        let taken = tutor::checked("Go", progress).is_ok();

        assert_eq!(
            taken,
            !topic.trim().is_empty() && !other.trim().is_empty(),
            "{topic:?} {other:?}"
        );
    }
}

#[test]
fn a_card_that_cannot_be_saved_refuses_the_progress() {
    let progress = Progress {
        cards: vec![card("  ".to_owned())],
        ..Progress::default()
    };

    assert!(tutor::checked("Rust", progress).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Progress is taken exactly when every name, note and count is within its limit.
    #[test]
    fn progress_is_taken_up_to_each_limit_and_no_further(
        letter in letter(),
        (topic, topic_fits) in around(Name::LONGEST),
        (area, area_fits) in around(Name::LONGEST),
        (areas, areas_fit) in around(MOST_AREAS),
        (name, name_fits) in around(Name::LONGEST),
        (concept, concept_fits) in around(Name::LONGEST),
        (notes, notes_fit) in around(LONGEST_TEXT),
        (subskill_notes, subskill_notes_fit) in around(LONGEST_TEXT),
        (front, front_fits) in around(LONGEST_TEXT),
        (parent, parent_fits) in around(Name::LONGEST),
        (required, required_fits) in around(Name::LONGEST),
        (requires, requires_fit) in around(MOST_REQUIRED),
        (elsewhere_topic, elsewhere_topic_fits) in around(Name::LONGEST),
        (elsewhere_subskill, elsewhere_subskill_fits) in around(Name::LONGEST),
        (elsewhere, elsewhere_fits) in around(MOST_REQUIRED),
        (concepts, concepts_fit) in around(MOST_CONCEPTS_PER_SUBSKILL),
        pushed in 0usize..15,
    ) {
        // One input at a time sits at its drawn length; the rest stay short.
        let at = |index: usize, length: usize| if pushed == index { length } else { 3 };
        let fits = [
            topic_fits, area_fits, areas_fit, name_fits, concept_fits, notes_fit, subskill_notes_fit, front_fits,
            parent_fits, required_fits, requires_fit, elsewhere_topic_fits, elsewhere_subskill_fits, elsewhere_fits,
            concepts_fit,
        ];

        let mut entry = subskill(text(at(3, name), letter));
        entry.concept = Some(text(at(4, concept), letter));
        entry.notes = Some(text(at(6, subskill_notes), letter));
        entry.parent = Some(text(at(8, parent), letter));
        entry.requires = Some(
            std::iter::once(text(at(9, required), letter))
                .chain((1..if pushed == 10 { requires } else { 2 }).map(|index| format!("part {index}")))
                .collect(),
        );
        entry.requires_elsewhere = Some(
            std::iter::once(Elsewhere {
                topic: text(at(11, elsewhere_topic), letter),
                subskill: text(at(12, elsewhere_subskill), letter),
            })
            .chain((1..if pushed == 13 { elsewhere } else { 2 }).map(|index| Elsewhere {
                topic: "Other".to_owned(),
                subskill: format!("part {index}"),
            }))
            .collect(),
        );
        entry.concepts = Some(
            (0..if pushed == 14 { concepts } else { 2 })
                .map(|index| format!("concept {index}"))
                .collect(),
        );

        let area_count = if pushed == 2 { areas } else { 2 };
        let progress = Progress {
            subskills: vec![entry],
            notes: Some(text(at(5, notes), letter)),
            target_level: None,
            areas: Some(
                std::iter::once(text(at(1, area), letter))
                    .chain((1..area_count).map(|index| format!("area {index}")))
                    .collect(),
            ),
            cards: vec![card(text(at(7, front), letter))],
            keep_answers: None,
        };

        let taken = tutor::checked(&text(at(0, topic), letter), progress).is_ok();

        prop_assert_eq!(taken, fits[pushed], "input {} pushed", pushed);
    }

    /// A request id is its text trimmed, of one to a hundred characters.
    #[test]
    fn a_request_id_is_taken_up_to_its_longest(
        letter in letter(),
        (length, fits) in around(RequestId::LONGEST),
        padding in 0usize..3,
    ) {
        let id = text(length, letter);
        let sent = format!("{}{id}{}", " ".repeat(padding), " ".repeat(padding));

        match RequestId::new(&sent) {
            Some(taken) => {
                prop_assert!(fits && length > 0);
                prop_assert_eq!(taken.as_str(), id.as_str());
            }
            None => prop_assert!(!fits || length == 0),
        }
    }
}

#[test]
fn an_empty_request_id_is_not_one() {
    assert!(RequestId::new("").is_none());
    assert!(RequestId::new("   ").is_none());
}
