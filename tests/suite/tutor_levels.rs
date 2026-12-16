//! The tutor's subskill rows: level history, diagnostic levels, cards linked to subskills and
//! credited when a level passes them, and concepts and areas that link topics.

use std::collections::BTreeMap;

use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use proptest::prelude::*;
use serde_json::Value;

use crate::common::{call, learner, refused, samples, try_call};

const NAMES: [&str; 3] = ["Ownership", "ownership", " Borrowing "];
const SOURCES: [Option<&str>; 4] = [None, Some("diagnostic"), Some("session"), Some("review")];

fn subskill<'a>(saved: &'a Value, name: &str) -> &'a Value {
    saved["subskills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|subskill| subskill["name"].as_str().unwrap().eq_ignore_ascii_case(name.trim()))
        .unwrap_or_else(|| panic!("no {name} in {saved}"))
}

#[derive(Clone, Debug, Default)]
struct Row {
    level: u8,
    diagnosed: Option<u8>,
    history: Vec<(u8, &'static str)>,
}

#[laravel::test]
async fn levels_and_their_history_agree_with_the_model(app: Application) {
    let reports = prop::collection::vec(
        (
            prop::sample::select(NAMES.to_vec()),
            0u8..=7,
            prop::sample::select(SOURCES.to_vec()),
        ),
        1..10,
    );

    for reports in samples(reports) {
        app.travel(1.minutes());

        let (_, token) = learner().await;
        let mut rows: BTreeMap<String, Row> = BTreeMap::new();

        for &(name, level, source) in &reports {
            let level_sent = level;
            let level = level.min(5);
            let saved = call(
                &app,
                &token,
                "tutor_state",
                json!({ "topic": "Rust", "subskills": [{ "name": name, "level": level_sent, "source": source, "new": true }] }),
            )
            .await;

            let key = name.trim().to_ascii_lowercase();
            let is_new = !rows.contains_key(&key);
            let row = rows.entry(key).or_default();

            if is_new || row.level != level || source.is_some() {
                row.history.push((level, source.unwrap_or("session")));
            }
            row.level = level;
            if source == Some("diagnostic") {
                row.diagnosed = Some(level);
            }

            let got = subskill(&saved, name);
            let history: Vec<(u8, &str)> = got["history"]
                .as_array()
                .unwrap()
                .iter()
                .map(|change| {
                    (
                        change["level"].as_u64().unwrap() as u8,
                        change["source"].as_str().unwrap(),
                    )
                })
                .collect();

            assert_eq!(got["level"], row.level, "{reports:?}");
            assert_eq!(got["diagnosed_level"], json!(row.diagnosed), "{reports:?}");
            assert_eq!(history, row.history, "{reports:?}");
            assert_eq!(!got["mastered_at"].is_null(), row.level >= 4, "{reports:?}");
            assert_eq!(saved["subskills"].as_array().unwrap().len(), rows.len(), "{reports:?}");
        }
    }
}

/// Where a card stands when the level changes: never studied, studied long ago and due again,
/// or studied today and not due yet.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Studied {
    Never,
    Due,
    Today,
}

#[derive(Clone, Debug)]
struct Credit {
    cards: Vec<(Option<u8>, Studied)>,
    before: u8,
    after: u8,
    source: Option<&'static str>,
}

fn credits() -> impl Strategy<Value = Credit> {
    let studied = prop::sample::select(vec![Studied::Never, Studied::Due, Studied::Today]);

    (
        prop::collection::vec((prop::option::of(1u8..=5), studied), 1..7),
        0u8..=5,
        prop::sample::select(SOURCES.to_vec()),
    )
        .prop_flat_map(|(cards, before, source)| {
            // A level reported again unchanged, as often as a new one.
            let after = prop_oneof![Just(before), 0u8..=5];

            (Just(cards), Just(before), after, Just(source))
        })
        .prop_map(|(cards, before, after, source)| Credit {
            cards,
            before,
            after,
            source,
        })
}

async fn review(app: &Application, token: &str, ids: &[u64], cards: &[(Option<u8>, Studied)], when: Studied) -> usize {
    let reviewed: Vec<Value> = ids
        .iter()
        .zip(cards)
        .filter(|(_, (_, studied))| *studied == when)
        .map(|(id, _)| json!({ "card_id": id, "grade": "good" }))
        .collect();
    if !reviewed.is_empty() {
        call(app, token, "record_reviews", json!({ "reviews": reviewed })).await;
    }

    reviewed.len()
}

#[laravel::test]
async fn raising_a_level_credits_the_new_and_due_cards_it_passes(app: Application) {
    for case in samples(credits()) {
        app.travel(1.minutes());

        let (_, token) = learner().await;
        let cards: Vec<Value> = case
            .cards
            .iter()
            .enumerate()
            .map(|(index, (level, _))| {
                json!({ "front": format!("Q{index}"), "back": "A", "subskill": "closures", "level": level })
            })
            .collect();
        let first = call(
            &app,
            &token,
            "tutor_state",
            json!({ "topic": "Rust", "subskills": [{ "name": "Closures", "level": case.before }], "cards": cards }),
        )
        .await;
        assert_eq!(
            first["cards_credited"], 0,
            "cards made in the same save aren't credited: {case:?}"
        );

        let subskill_id = subskill(&first, "Closures")["id"].clone();
        let made = call(&app, &token, "get_due_cards", json!({ "subskill_id": subskill_id })).await;
        let ids: Vec<u64> = made["cards"]
            .as_array()
            .unwrap()
            .iter()
            .map(|card| card["id"].as_u64().unwrap())
            .collect();
        assert_eq!(ids.len(), case.cards.len(), "{case:?}");

        review(&app, &token, &ids, &case.cards, Studied::Due).await;
        app.travel(60.days());
        let studied_today = review(&app, &token, &ids, &case.cards, Studied::Today).await;

        let saved = call(
            &app,
            &token,
            "tutor_state",
            json!({ "topic": "Rust", "subskills": [{ "name": "closures", "level": case.after, "source": case.source }] }),
        )
        .await;

        let placed = matches!(case.source, Some("diagnostic" | "review"));
        let passes = |level: &Option<u8>| level.is_some_and(|level| level <= case.after);
        let credited: Vec<bool> = case
            .cards
            .iter()
            .map(|(level, studied)| (case.after > case.before || placed) && *studied != Studied::Today && passes(level))
            .collect();
        let still = |when: Studied| {
            case.cards
                .iter()
                .zip(&credited)
                .filter(|((_, studied), credited)| *studied == when && !**credited)
                .count()
        };
        let (still_new, still_due) = (still(Studied::Never), still(Studied::Due));

        assert_eq!(
            saved["cards_credited"],
            credited.iter().filter(|c| **c).count(),
            "{case:?}"
        );

        let round = call(&app, &token, "get_due_cards", json!({ "subskill_id": subskill_id })).await;
        assert_eq!(
            round["cards"].as_array().unwrap().len(),
            still_new + still_due,
            "{case:?}"
        );
        assert_eq!(
            round["new_cards_left_today"],
            20 - studied_today - still_new,
            "credited cards don't use up the day's new cards: {case:?}"
        );

        let stats = &subskill(&saved, "Closures")["cards"];
        assert_eq!(stats["total"], case.cards.len(), "{case:?}");
        assert_eq!(stats["new"], still_new, "{case:?}");
        assert_eq!(stats["due"], still_due, "{case:?}");
        assert!(stats["retention"].is_null(), "first reviews aren't recalls: {case:?}");
    }
}

#[laravel::test]
async fn concepts_and_areas_link_what_the_learner_knows_across_topics(app: Application) {
    let (_, token) = learner().await;

    call(
        &app,
        &token,
        "tutor_state",
        json!({
            "topic": "PHP",
            "areas": ["Programming"],
            "subskills": [{ "name": "Closures in PHP", "level": 4, "concept": "Closures" }],
        }),
    )
    .await;
    call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "Algorithms", "areas": ["Math", "Computer science", " math "] }),
    )
    .await;

    let rust = call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "Rust", "areas": ["programming"] }),
    )
    .await;
    let related: Vec<&str> = rust["related"]["topics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|topic| topic["topic"].as_str().unwrap())
        .collect();
    assert_eq!(related, ["PHP"]);
    assert_eq!(rust["related"]["topics"][0]["strongest"][0]["concept"], "Closures");
    assert_eq!(
        rust["related"]["concepts"],
        json!([{ "name": "Closures", "level": 4, "tested": true, "topics": ["PHP"] }])
    );

    let rust = call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "Rust", "subskills": [{ "name": "Closures in Rust", "level": 1, "concept": "closures", "new": true }] }),
    )
    .await;
    assert_eq!(subskill(&rust, "Closures in Rust")["concept"], "Closures");
    assert_eq!(
        subskill(&rust, "Closures in Rust")["known_elsewhere"],
        json!([{ "concept": "Closures", "topic": "PHP", "subskill": "Closures in PHP", "level": 4 }])
    );

    let discrete = call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "Discrete math", "areas": ["Math"] }),
    )
    .await;
    assert_eq!(discrete["related"]["topics"][0]["topic"], "Algorithms");
    assert_eq!(discrete["related"]["topics"].as_array().unwrap().len(), 1);

    let listed = call(&app, &token, "tutor_state", json!({})).await;
    let algorithms = listed["topics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|topic| topic["topic"] == "Algorithms")
        .unwrap();
    assert_eq!(algorithms["areas"], json!(["Math", "Computer science"]));

    let read = call(&app, &token, "tutor_state", json!({ "topic": "Go" })).await;
    assert!(read["skill_map"].is_null());
    assert_eq!(read["topic"], "Go");
    assert!(read["next_step"].as_str().unwrap().contains("go-ahead"));
    assert!(read["next_step"].as_str().unwrap().contains("related.concepts"));
    assert!(read["next_step"].as_str().unwrap().contains("saved with `cards`"));
    assert_eq!(read["related"]["concepts"][0]["name"], "Closures");
}

#[laravel::test]
async fn a_topic_with_no_map_is_read_against_the_topics_the_learner_has(app: Application) {
    let (_, token) = learner().await;
    for topic in ["C++", "Spanish grammar", "Chess"] {
        call(
            &app,
            &token,
            "tutor_state",
            json!({ "topic": topic, "areas": ["Study"] }),
        )
        .await;
    }
    let similar = async |topic: &str| {
        call(&app, &token, "tutor_state", json!({ "topic": topic })).await["similar_topics"].clone()
    };

    assert_eq!(similar("C++ pointers").await, json!(["C++"]));
    assert_eq!(similar("c++").await, json!(["C++"]));
    assert_eq!(similar("Grammar, Spanish").await, json!(["Spanish grammar"]));
    assert_eq!(similar("Spanish").await, json!(["Spanish grammar"]));
    assert_eq!(similar("C").await, json!([]));
    assert_eq!(similar("Italian grammar").await, json!([]));

    let part = call(&app, &token, "tutor_state", json!({ "topic": "Chess openings" })).await;
    assert_eq!(part["other_topics"], json!(["Chess", "Spanish grammar", "C++"]));
    let next_step = part["next_step"].as_str().unwrap();
    assert!(next_step.contains("already has \"Chess\""));
    assert!(next_step.contains("belongs in that topic"));

    let unrelated = call(&app, &token, "tutor_state", json!({ "topic": "Welding" })).await;
    assert!(
        unrelated["next_step"]
            .as_str()
            .unwrap()
            .contains("`other_topics` names")
    );

    let (_, newcomer) = learner().await;
    let first = call(&app, &newcomer, "tutor_state", json!({ "topic": "Chess" })).await;
    assert_eq!(first["other_topics"], json!([]));
    assert!(!first["next_step"].as_str().unwrap().contains("other_topics"));
}

#[laravel::test]
async fn a_concept_never_tested_still_links_topics_and_says_so(app: Application) {
    let (_, token) = learner().await;

    let first = call(&app, &token, "tutor_state", json!({ "topic": "Go" })).await;
    assert!(!first["next_step"].as_str().unwrap().contains("related.concepts"));

    call(
        &app,
        &token,
        "tutor_state",
        json!({
            "topic": "Python",
            "areas": ["Programming"],
            "subskills": [
                { "name": "Dictionaries", "level": 0, "concept": "hash maps" },
                { "name": "Recursion", "level": 0, "concept": "recursion", "source": "diagnostic" },
            ],
        }),
    )
    .await;

    let read = call(&app, &token, "tutor_state", json!({ "topic": "JavaScript" })).await;
    let concepts = read["related"]["concepts"].as_array().unwrap();
    let tested = |name: &str| concepts.iter().find(|concept| concept["name"] == name).unwrap()["tested"].clone();
    assert_eq!(tested("hash maps"), json!(false));
    assert_eq!(tested("recursion"), json!(true));
    assert!(read["next_step"].as_str().unwrap().contains("tested: false"));
}

#[laravel::test]
async fn cards_must_name_a_subskill_on_the_map(app: Application) {
    let (_, token) = learner().await;

    let unknown = try_call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "Rust", "cards": [{ "front": "Q", "back": "A", "subskill": "Lifetimes" }] }),
    )
    .await;
    assert!(refused(&unknown), "{unknown}");

    let areas: Vec<String> = (0..11).map(|index| format!("Area {index}")).collect();
    let too_many = try_call(&app, &token, "tutor_state", json!({ "topic": "Rust", "areas": areas })).await;
    assert!(refused(&too_many), "{too_many}");

    let listed = call(&app, &token, "tutor_state", json!({})).await;
    assert_eq!(listed["topics"], json!([]), "nothing is saved from a refused call");
}

#[laravel::test]
async fn retention_counts_the_learners_own_recalls(app: Application) {
    let (_, token) = learner().await;

    let saved = call(
        &app,
        &token,
        "tutor_state",
        json!({
            "topic": "Rust",
            "subskills": [{ "name": "Traits", "level": 1 }],
            "cards": [{ "front": "Q", "back": "A", "subskill": "Traits", "level": 2 }],
        }),
    )
    .await;
    let subskill_id = subskill(&saved, "Traits")["id"].clone();
    let round = call(&app, &token, "get_due_cards", json!({ "subskill_id": subskill_id })).await;
    let card_id = round["cards"][0]["id"].clone();

    for grade in ["good", "again", "good"] {
        call(
            &app,
            &token,
            "record_reviews",
            json!({ "reviews": [{ "card_id": card_id, "grade": grade }] }),
        )
        .await;
        app.travel(30.days());
    }

    let read = call(&app, &token, "tutor_state", json!({ "topic": "Rust" })).await;
    let stats = &subskill(&read, "Traits")["cards"];

    assert_eq!(stats["retention"], 0.5);
    assert_eq!(stats["lapses"], 1);
    assert_eq!(stats["due"], 1);
}

#[laravel::test]
async fn history_shows_the_latest_thirty_changes(app: Application) {
    let (_, token) = learner().await;
    let mut saved = Value::Null;

    for step in 0..35u64 {
        saved = call(
            &app,
            &token,
            "tutor_state",
            json!({ "topic": "Rust", "subskills": [{ "name": "Traits", "level": step % 6, "source": "review" }] }),
        )
        .await;
    }

    let levels: Vec<u64> = subskill(&saved, "Traits")["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|change| change["level"].as_u64().unwrap())
        .collect();

    assert_eq!(levels, (5..35u64).map(|step| step % 6).collect::<Vec<_>>());
}

/// A card is credited when its subskill's level rises to it in a session, and when a diagnostic
/// or a review places the subskill there without raising it. A session at the same level credits
/// nothing.
#[laravel::test]
async fn a_raise_or_a_placement_credits_cards_by_itself(app: Application) {
    for (case, (after, source, credited)) in [
        (3, None, 1),
        (3, Some("session"), 1),
        (2, Some("diagnostic"), 1),
        (2, Some("review"), 1),
        (2, None, 0),
        (2, Some("session"), 0),
    ]
    .into_iter()
    .enumerate()
    {
        app.travel(1.minutes());

        let (_, token) = learner().await;
        // The card's level is one the subskill has from the start, so only the save decides.
        call(
            &app,
            &token,
            "tutor_state",
            json!({
                "topic": "Rust",
                "subskills": [{ "name": "Closures", "level": 2 }],
                "cards": [{ "front": "Q", "back": "A", "subskill": "closures", "level": 2 }],
            }),
        )
        .await;

        let saved = call(
            &app,
            &token,
            "tutor_state",
            json!({ "topic": "Rust", "subskills": [{ "name": "closures", "level": after, "source": source }] }),
        )
        .await;

        assert_eq!(saved["cards_credited"], credited, "case {case}: {after} {source:?}");
    }
}

/// A subskill with parts has its own cards credited only when its parts raise it, and is newly
/// mastered only the first time they take it to mastery.
#[laravel::test]
async fn a_subskill_with_parts_credits_and_masters_only_as_its_parts_raise_it(app: Application) {
    let (_, token) = learner().await;
    let save = |subskills: Value| {
        call(
            &app,
            &token,
            "tutor_state",
            json!({ "topic": "Rust", "subskills": subskills }),
        )
    };
    let first = call(
        &app,
        &token,
        "tutor_state",
        json!({
            "topic": "Rust",
            "subskills": [
                { "name": "Ownership", "level": 0 },
                { "name": "Moves", "level": 2, "parent": "Ownership" },
                { "name": "Borrowing", "level": 2, "parent": "Ownership" },
                { "name": "Traits", "level": 1 },
            ],
            "cards": [{ "front": "Q", "back": "A", "subskill": "ownership", "level": 1 }],
        }),
    )
    .await;
    assert_eq!(first["cards_credited"], 0, "{first}");

    let elsewhere = save(json!([{ "name": "Traits", "level": 2 }])).await;
    assert_eq!(
        elsewhere["cards_credited"], 0,
        "Ownership stayed where it was: {elsewhere}"
    );

    let raised = save(json!([{ "name": "Moves", "level": 4 }, { "name": "Borrowing", "level": 4 }])).await;
    assert_eq!(raised["cards_credited"], 1, "{raised}");
    assert!(
        raised["newly_mastered"]
            .as_array()
            .unwrap()
            .contains(&json!("Ownership")),
        "{raised}"
    );

    let higher = save(json!([{ "name": "Moves", "level": 5 }, { "name": "Borrowing", "level": 5 }])).await;
    assert_eq!(higher["newly_mastered"], json!([]), "{higher}");
}

#[laravel::test]
async fn a_map_says_its_overall_progress_and_next_subskill_as_its_card_shows_them(app: Application) {
    let (_, token) = learner().await;
    let subskills = json!([
        { "name": "Access control models", "level": 2, "source": "diagnostic" },
        { "name": "Profiles", "level": 3, "source": "diagnostic", "requires": ["Access control models"] },
        { "name": "Path rules", "level": 1, "source": "diagnostic", "requires": ["Access control models"] },
        { "name": "Tooling", "level": 2, "source": "diagnostic", "requires": ["Profiles"] },
    ]);

    let saved = call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "Sandboxing", "areas": ["Security"], "subskills": subskills }),
    )
    .await;
    let read = call(&app, &token, "tutor_state", json!({ "topic": "Sandboxing" })).await;

    for result in [&saved, &read] {
        assert_eq!(result["overall_progress"], json!(0.5), "{result}");
        assert_eq!(result["next_subskill"], "Access control models", "{result}");
    }

    let parted = call(
        &app,
        &token,
        "tutor_state",
        json!({
            "topic": "Sandboxing",
            "subskills": [
                { "name": "Globs", "level": 4, "parent": "Path rules", "new": true },
                { "name": "Links", "level": 0, "parent": "Path rules", "new": true },
            ],
        }),
    )
    .await;
    assert_eq!(parted["overall_progress"], json!(0.55), "{parted}");
}
