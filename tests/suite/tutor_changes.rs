//! What a save changed, for the card to lead with: the subskills it added or moved, and the cards
//! and answers it kept on each.

use std::collections::BTreeMap;

use laravel::testing::prelude::*;
use proptest::prelude::*;
use serde_json::Value;

use crate::common::{call, learner, samples};

async fn save(app: &Application, token: &str, arguments: Value) -> Value {
    let mut sent = json!({ "topic": "Rust" });
    sent.as_object_mut()
        .unwrap()
        .extend(arguments.as_object().unwrap().clone());

    call(app, token, "tutor_state", sent).await
}

fn names(changed: &Value) -> Vec<&str> {
    changed
        .as_array()
        .unwrap()
        .iter()
        .map(|change| change["name"].as_str().unwrap())
        .collect()
}

#[laravel::test]
async fn a_new_subskill_is_changed_from_nothing(app: Application) {
    let (_, token) = learner().await;

    let saved = save(&app, &token, json!({ "subskills": [{ "name": "Moves", "level": 2 }] })).await;
    let changed = &saved["changed"][0];

    assert_eq!(names(&saved["changed"]), ["Moves"]);
    assert_eq!(changed["id"], saved["subskills"][0]["id"]);
    assert_eq!(changed["from"], Value::Null);
    assert_eq!(changed["level"], 2);
    assert_eq!(changed["cards_created"], 0);
    assert_eq!(changed["answers_saved"], 0);
}

#[laravel::test]
async fn a_save_answers_without_the_map_unless_asked_for_it(app: Application) {
    let (_, token) = learner().await;
    let sent = json!({
        "notes": "Long notes that a save has no reason to send back.",
        "subskills": [
            { "name": "Ownership", "level": 0 },
            { "name": "Moves", "level": 4, "parent": "Ownership", "notes": "Solid." },
            { "name": "Borrows", "level": 1, "parent": "Ownership" },
            { "name": "Traits", "level": 2, "requires": ["Ownership"] },
        ],
    });
    let mut brief = sent.clone();
    brief["full"] = json!(false);

    let saved = save(&app, &token, brief).await;

    for left_out in ["subskills", "related"] {
        assert_eq!(saved[left_out], Value::Null, "{left_out}");
    }
    assert_eq!(
        saved["skill_map"],
        json!({ "id": saved["skill_map"]["id"], "topic": "Rust", "target_level": 4, "areas": [] })
    );
    assert_eq!((&saved["subskills_rated"], &saved["at_target"]), (&json!(3), &json!(1)));
    assert_eq!(saved["overall_progress"], (1.0 + 0.25 + 0.5) / 3.0);
    assert_eq!(names(&saved["changed"]), ["Ownership", "Moves", "Borrows", "Traits"]);
    let ownership = &saved["changed"][0];
    assert_eq!(
        (&ownership["has_parts"], &ownership["progress"]),
        (&json!(true), &json!(0.625))
    );
    assert_eq!(saved["changed"][1]["parent_id"], ownership["id"]);
    assert_eq!(saved["next_subskill"], "Borrows");
    assert_eq!(saved["next"], saved["changed"][2]["id"]);
    assert_eq!(saved["keep_answers"], "ask");
    assert!(!saved.to_string().contains("Solid."), "{saved}");

    let whole = save(&app, &token, sent).await;
    assert_eq!(whole["subskills"].as_array().unwrap().len(), 4);
    assert_eq!(whole["next"], saved["next"]);
    assert_eq!(names(&whole["changed"]), Vec::<&str>::new());
}

#[laravel::test]
async fn a_brief_read_gives_each_subskill_its_place_and_level_only(app: Application) {
    let (_, token) = learner().await;
    save(
        &app,
        &token,
        json!({
            "notes": "Long notes that an outline leaves out.",
            "subskills": [
                { "name": "Ownership", "level": 0, "notes": "Solid." },
                { "name": "Moves", "level": 4, "parent": "Ownership", "concept": "ownership" },
                { "name": "Borrows", "level": 1, "parent": "Ownership", "requires": ["Moves"] },
            ],
        }),
    )
    .await;

    let whole = save(&app, &token, json!({})).await;
    let brief = save(&app, &token, json!({ "brief": true })).await;
    let ids: Vec<&Value> = whole["subskills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| &s["id"])
        .collect();

    assert_eq!(
        brief["subskills"],
        json!([
            { "id": ids[0], "name": "Ownership", "depth": 1, "has_parts": true, "level": 2 },
            { "id": ids[1], "name": "Moves", "parent_id": ids[0], "depth": 2, "level": 4 },
            { "id": ids[2], "name": "Borrows", "parent_id": ids[0], "depth": 2, "level": 1, "requires": [ids[1]] },
        ])
    );
    assert_eq!(
        brief["skill_map"],
        json!({ "id": whole["skill_map"]["id"], "topic": "Rust", "target_level": 4, "areas": [] })
    );
    for same in ["next", "next_subskill", "overall_progress", "keep_answers"] {
        assert_eq!(brief[same], whole[same], "{same}");
    }
    assert_eq!(brief["related"], Value::Null);
    assert!(!brief.to_string().contains("notes"), "{brief}");
}

#[laravel::test]
async fn only_what_moved_or_gained_is_changed(app: Application) {
    let (_, token) = learner().await;

    save(
        &app,
        &token,
        json!({ "keep_answers": true, "subskills": [
            { "name": "Moves", "level": 2 },
            { "name": "Traits", "level": 1 },
            { "name": "Lifetimes", "level": 0 },
            { "name": "Closures", "level": 3 },
        ] }),
    )
    .await;
    let saved = save(
        &app,
        &token,
        json!({
            "subskills": [
                { "name": "moves", "level": 3 },
                { "name": "Traits", "level": 1 },
                { "name": "Lifetimes", "level": 0, "answers": [{ "question": "Why 'a?", "result": "partly" }] },
            ],
            "cards": [
                { "front": "Q1", "back": "A1", "subskill": "Traits", "level": 1 },
                { "front": "Q2", "back": "A2", "subskill": "Traits", "level": 1 },
            ],
        }),
    )
    .await;
    let changed = saved["changed"].as_array().unwrap();

    assert_eq!(
        names(&saved["changed"]),
        ["Moves", "Traits", "Lifetimes"],
        "Closures wasn't sent"
    );
    assert_eq!(
        (changed[0]["from"].clone(), changed[0]["level"].clone()),
        (json!(2), json!(3))
    );
    assert_eq!(changed[1]["cards_created"], 2);
    assert_eq!(changed[1]["from"], changed[1]["level"]);
    assert_eq!(changed[2]["answers_saved"], 1);

    let unchanged = save(
        &app,
        &token,
        json!({ "subskills": [{ "name": "Closures", "level": 3 }] }),
    )
    .await;
    assert_eq!(unchanged["changed"], json!([]), "a level sent again moves nothing");

    let read = call(&app, &token, "tutor_state", json!({ "topic": "Rust" })).await;
    assert!(read.get("changed").is_none(), "a read changes nothing: {read}");
}

#[laravel::test]
async fn a_subskill_with_parts_is_changed_when_its_parts_move_it(app: Application) {
    let (_, token) = learner().await;

    save(
        &app,
        &token,
        json!({ "subskills": [
            { "name": "Ownership", "level": 0 },
            { "name": "Moves", "level": 1, "parent": "Ownership" },
            { "name": "Borrows", "level": 1, "parent": "Ownership" },
        ] }),
    )
    .await;
    let saved = save(
        &app,
        &token,
        json!({ "subskills": [{ "name": "Moves", "level": 3 }, { "name": "Borrows", "level": 2 }] }),
    )
    .await;
    let changed = saved["changed"].as_array().unwrap();

    assert_eq!(names(&saved["changed"]), ["Ownership", "Moves", "Borrows"]);
    assert_eq!(
        (changed[0]["from"].clone(), changed[0]["level"].clone()),
        (json!(1), json!(2))
    );
}

/// One save: a level for some of the parts, and cards and answers on some of them.
#[derive(Clone, Debug)]
struct Sent {
    name: &'static str,
    level: u8,
    cards: usize,
    answers: usize,
}

fn sent() -> impl Strategy<Value = Sent> {
    (
        prop::sample::select(vec!["Moves", "Borrows", "Traits"]),
        0..=5u8,
        0..3usize,
        0..3usize,
    )
        .prop_map(|(name, level, cards, answers)| Sent {
            name,
            level,
            cards,
            answers,
        })
}

/// Over any run of saves, `changed` names exactly the parts the model says were added, moved,
/// or given cards or answers, plus "Ownership" when its parts moved its level.
#[laravel::test]
async fn changes_agree_with_the_model(app: Application) {
    for saves in samples(prop::collection::vec(prop::collection::vec(sent(), 1..4), 1..6)) {
        let (_, token) = learner().await;
        let mut levels: BTreeMap<&str, u8> = BTreeMap::new();

        save(&app, &token, json!({ "keep_answers": true })).await;

        for batch in &saves {
            let mut latest: BTreeMap<&str, &Sent> = BTreeMap::new();
            for one in batch {
                latest.insert(one.name, one);
            }
            let subskills: Vec<Value> = std::iter::once(json!({ "name": "Ownership", "level": 0, "new": true }))
                .chain(batch.iter().map(|one| {
                    let answers: Vec<Value> = (0..one.answers)
                        .map(|n| json!({ "question": format!("{} {n}?", one.name), "result": "right" }))
                        .collect();
                    let parent = if one.name == "Traits" {
                        Value::Null
                    } else {
                        json!("Ownership")
                    };
                    json!({ "name": one.name, "level": one.level, "new": true, "parent": parent, "answers": answers })
                }))
                .collect();
            let cards: Vec<Value> = batch
                .iter()
                .flat_map(|one| {
                    (0..one.cards).map(
                        move |n| json!({ "front": format!("{} {n}", one.name), "back": "A", "subskill": one.name }),
                    )
                })
                .collect();
            let had_ownership = !levels.is_empty();
            let ownership_before = ownership(&levels);

            let saved = save(&app, &token, json!({ "subskills": subskills, "cards": cards })).await;

            let mut cards_on: BTreeMap<&str, usize> = BTreeMap::new();
            let mut answers_on: BTreeMap<&str, usize> = BTreeMap::new();
            for one in batch {
                *cards_on.entry(one.name).or_default() += one.cards;
                *answers_on.entry(one.name).or_default() += one.answers;
            }
            let mut expected: BTreeMap<&str, (Option<u8>, u8, usize, usize)> = BTreeMap::new();
            for (name, one) in &latest {
                let from = levels.get(name).copied();
                let (cards, answers) = (cards_on[name], answers_on[name]);
                if from != Some(one.level) || cards > 0 || answers > 0 {
                    expected.insert(name, (from, one.level, cards, answers));
                }
                levels.insert(name, one.level);
            }
            let ownership_after = ownership(&levels);
            if !had_ownership || ownership_before != ownership_after {
                expected.insert(
                    "Ownership",
                    (had_ownership.then_some(ownership_before), ownership_after, 0, 0),
                );
            }

            let actual: BTreeMap<&str, (Option<u8>, u8, usize, usize)> = saved["changed"]
                .as_array()
                .unwrap()
                .iter()
                .map(|change| {
                    (
                        change["name"].as_str().unwrap(),
                        (
                            change["from"].as_u64().map(|from| from as u8),
                            change["level"].as_u64().unwrap() as u8,
                            change["cards_created"].as_u64().unwrap() as usize,
                            change["answers_saved"].as_u64().unwrap() as usize,
                        ),
                    )
                })
                .collect();

            assert_eq!(actual, expected, "{saves:?} at {batch:?}");
        }
    }
}

/// "Ownership" takes its level from its parts, and is 0 while it has none.
fn ownership(levels: &BTreeMap<&str, u8>) -> u8 {
    let parts: Vec<i64> = ["Moves", "Borrows"]
        .iter()
        .filter_map(|name| levels.get(name))
        .map(|level| i64::from(*level))
        .collect();

    if parts.is_empty() {
        0
    } else {
        crate::common::rolled_up(&parts) as u8
    }
}
