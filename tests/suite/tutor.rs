//! Model-based test of the tutor's skill maps: random saves, reads and listings across a few
//! topics, played through `tutor_state`, agree at every step with a plain model of the rules.
//! A save to a topic that has a map adds only the subskills it marks `new`, and refuses any other
//! name the map doesn't have.

use std::collections::BTreeMap;

use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use proptest::prelude::*;
use serde_json::Value;

use crate::common::{call, learner, refused, samples, try_call};

const MASTERY: u8 = 4;
const DEFAULT_TARGET: u8 = 4;

/// " Rust " is the same topic as "Rust", and "rust" is another one.
const TOPICS: [&str; 4] = ["Rust", " Rust ", "rust", "Go"];
const SUBSKILLS: [&str; 4] = ["Ownership", "ownership", " Borrowing ", "Lifetimes"];

#[derive(Clone, Debug)]
struct Reported {
    name: &'static str,
    level: u8,
    notes: Option<String>,
    new: bool,
}

#[derive(Clone, Debug)]
enum Step {
    Save {
        topic: &'static str,
        subskills: Vec<Reported>,
        notes: Option<String>,
        target_level: Option<u8>,
        cards: usize,
    },
    Read(&'static str),
    List,
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let reported = (
        prop::sample::select(SUBSKILLS.to_vec()),
        0u8..=7,
        prop::option::of("[a-z]{1,6}"),
        any::<bool>(),
    )
        .prop_map(|(name, level, notes, new)| Reported {
            name,
            level,
            notes,
            new,
        });
    let save = (
        prop::sample::select(TOPICS.to_vec()),
        prop::collection::vec(reported, 0..4),
        prop::option::of("[a-z]{1,6}"),
        prop::option::of(1u8..=7),
        0usize..=2,
    )
        .prop_filter("a save sends something", |(_, subskills, notes, target, cards)| {
            !subskills.is_empty() || notes.is_some() || target.is_some() || *cards > 0
        })
        .prop_map(|(topic, subskills, notes, target_level, cards)| Step::Save {
            topic,
            subskills,
            notes,
            target_level,
            cards,
        });

    let step = prop_oneof![
        4 => save,
        2 => prop::sample::select(TOPICS.to_vec()).prop_map(Step::Read),
        1 => Just(Step::List),
    ];

    prop::collection::vec(step, 1..12)
}

#[derive(Clone, Debug)]
struct Subskill {
    name: String,
    level: u8,
    notes: Option<String>,
}

#[derive(Clone, Debug)]
struct Map {
    subskills: Vec<Subskill>,
    target_level: u8,
    notes: Option<String>,
    has_deck: bool,
}

impl Map {
    /// Complete once every subskill reaches the target, and there is at least one.
    fn complete(&self) -> bool {
        !self.subskills.is_empty()
            && self
                .subskills
                .iter()
                .all(|subskill| subskill.level >= self.target_level)
    }

    fn json(&self, topic: &str) -> Value {
        json!({
            "topic": topic,
            "target_level": self.target_level,
            "notes": self.notes,
            "has_deck": self.has_deck,
            "subskills": self.subskills.iter().map(|subskill| {
                json!({ "name": subskill.name, "level": subskill.level, "notes": subskill.notes })
            }).collect::<Vec<_>>(),
        })
    }
}

/// The name a save to a mapped topic sends without `new` that the map doesn't have, if any.
fn unknown(maps: &BTreeMap<String, Map>, step: &Step) -> Option<&'static str> {
    let Step::Save { topic, subskills, .. } = step else {
        unreachable!()
    };
    let map = maps.get(topic.trim())?;
    let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());

    subskills
        .iter()
        .find(|reported| {
            !map.subskills.iter().any(|known| same(&known.name, reported.name))
                && !subskills
                    .iter()
                    .any(|other| other.new && same(other.name, reported.name))
        })
        .map(|reported| reported.name)
}

/// Saving merges reported subskills into the known ones by name, ignoring case, and caps levels at 5.
fn save(maps: &mut BTreeMap<String, Map>, step: &Step) -> Value {
    let Step::Save {
        topic,
        subskills,
        notes,
        target_level,
        cards,
    } = step
    else {
        unreachable!()
    };
    let topic = topic.trim().to_owned();
    let map = maps.entry(topic.clone()).or_insert(Map {
        subskills: Vec::new(),
        target_level: DEFAULT_TARGET,
        notes: None,
        has_deck: false,
    });
    let mut newly_mastered = Vec::new();

    for reported in subskills {
        let name = reported.name.trim();
        let level = reported.level.min(5);

        match map
            .subskills
            .iter_mut()
            .find(|known| known.name.eq_ignore_ascii_case(name))
        {
            Some(known) => {
                if level >= MASTERY && known.level < MASTERY {
                    newly_mastered.push(known.name.clone());
                }
                known.level = level;
                known.notes = reported.notes.clone().or(known.notes.take());
            }
            None => {
                if level >= MASTERY {
                    newly_mastered.push(name.to_owned());
                }
                map.subskills.push(Subskill {
                    name: name.to_owned(),
                    level,
                    notes: reported.notes.clone(),
                });
            }
        }
    }

    if let Some(target) = target_level {
        map.target_level = (*target).min(5);
    }
    if notes.is_some() {
        map.notes = notes.clone();
    }
    map.has_deck |= *cards > 0;

    let complete = map.complete();

    json!({
        "skill_map": map.json(&topic),
        "cards_created": cards,
        "newly_mastered": newly_mastered,
        "complete": complete,
    })
}

/// The parts of a saved skill map the model predicts; ids and times aren't among them.
fn comparable(map: &Value) -> Value {
    if map.is_null() {
        return Value::Null;
    }

    json!({
        "topic": map["topic"],
        "target_level": map["target_level"],
        "notes": map["notes"],
        "has_deck": !map["deck_id"].is_null(),
        "subskills": map["subskills"].as_array().unwrap().iter().map(|subskill| {
            json!({ "name": subskill["name"], "level": subskill["level"], "notes": subskill.get("notes").cloned().unwrap_or(Value::Null) })
        }).collect::<Vec<_>>(),
    })
}

#[laravel::test]
async fn skill_maps_agree_with_the_model(app: Application) {
    for steps in samples(steps()) {
        app.travel(1.minutes());

        let (_, token) = learner().await;
        let mut maps = BTreeMap::new();

        for step in &steps {
            match step {
                Step::Save {
                    topic,
                    subskills,
                    notes,
                    target_level,
                    cards,
                } => {
                    let sent: Vec<Value> = subskills
                        .iter()
                        .map(|reported| json!({ "name": reported.name, "level": reported.level, "notes": reported.notes, "new": reported.new }))
                        .collect();
                    let cards: Vec<Value> = (0..*cards)
                        .map(|index| json!({ "front": format!("Missed {index}"), "back": "Answer" }))
                        .collect();
                    let arguments = json!({ "topic": topic, "subskills": sent, "notes": notes, "target_level": target_level, "cards": cards });

                    if let Some(name) = unknown(&maps, step) {
                        let result = try_call(&app, &token, "tutor_state", arguments).await;
                        let message = result["content"][0]["text"].as_str().unwrap_or_default();

                        assert!(refused(&result), "{step:?} in {steps:#?}: {result}");
                        assert!(
                            message.contains(name.trim()) && message.contains("`new: true`"),
                            "{message}"
                        );
                        continue;
                    }

                    let got = call(&app, &token, "tutor_state", arguments).await;
                    let listed: Vec<&str> = got["subskills"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|subskill| subskill["name"].as_str().unwrap())
                        .collect();
                    let mapped: Vec<&str> = got["skill_map"]["subskills"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|subskill| subskill["name"].as_str().unwrap())
                        .collect();
                    assert_eq!(listed, mapped, "the overview keeps the map's order: {steps:#?}");
                    let got = json!({
                        "skill_map": comparable(&got["skill_map"]),
                        "cards_created": got["cards_created"],
                        "newly_mastered": got["newly_mastered"],
                        "complete": got["complete"],
                    });

                    assert_eq!(got, save(&mut maps, step), "{step:?} in {steps:#?}");
                }
                Step::Read(topic) => {
                    let got = call(&app, &token, "tutor_state", json!({ "topic": topic })).await;
                    let topic = topic.trim();
                    let expected = maps.get(topic).map_or(Value::Null, |map| map.json(topic));

                    assert_eq!(comparable(&got["skill_map"]), expected, "{step:?} in {steps:#?}");
                    assert_eq!(
                        got["next_step"].is_string(),
                        expected.is_null(),
                        "a missing map, and only a missing map, says to start one: {step:?}"
                    );
                }
                Step::List => {
                    let got = call(&app, &token, "tutor_state", json!({})).await;
                    let mut topics: Vec<&str> = got["skill_maps"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|map| map["topic"].as_str().unwrap())
                        .collect();
                    topics.sort_unstable();

                    assert_eq!(
                        topics,
                        maps.keys().map(String::as_str).collect::<Vec<_>>(),
                        "{steps:#?}"
                    );

                    for listed in got["topics"].as_array().unwrap() {
                        let map = &maps[listed["topic"].as_str().unwrap()];
                        let summary = json!({
                            "subskills": map.subskills.len(),
                            "mastered": map.subskills.iter().filter(|subskill| subskill.level >= MASTERY).count(),
                            "target_level": map.target_level,
                            "complete": map.complete(),
                        });

                        assert_eq!(
                            json!({
                                "subskills": listed["subskills"],
                                "mastered": listed["mastered"],
                                "target_level": listed["target_level"],
                                "complete": listed["complete"],
                            }),
                            summary,
                            "{listed} in {steps:#?}"
                        );
                    }
                }
            }
        }
    }
}

#[laravel::test]
async fn a_topic_without_subskills_is_never_complete(app: Application) {
    let (_, token) = learner().await;

    let saved = call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "Rust", "notes": "Start with ownership" }),
    )
    .await;
    let listed = call(&app, &token, "tutor_state", json!({})).await;

    assert_eq!(saved["complete"], false);
    assert_eq!(listed["topics"][0]["subskills"], 0);
    assert_eq!(listed["topics"][0]["complete"], false, "{listed}");
}

#[laravel::test]
async fn a_misspelled_subskill_is_refused_and_the_map_keeps_its_own(app: Application) {
    let (_, token) = learner().await;
    let map = json!({
        "topic": "Azure storage",
        "subskills": [
            { "name": "Redundancy", "level": 1 },
            { "name": "LRS", "level": 2, "parent": "Redundancy" },
        ],
    });
    call(&app, &token, "tutor_state", map).await;
    let before = call(&app, &token, "tutor_state", json!({ "topic": "Azure storage" })).await;

    let typo = try_call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "Azure storage", "subskills": [{ "name": "Redundancy, GZRS", "level": 3 }] }),
    )
    .await;
    let message = typo["content"][0]["text"].as_str().unwrap_or_default();

    assert!(refused(&typo), "{typo}");
    assert!(message.contains("Did you mean \"Redundancy\"?"), "{message}");
    assert_eq!(
        call(&app, &token, "tutor_state", json!({ "topic": "Azure storage" })).await["skill_map"],
        before["skill_map"],
        "nothing was saved"
    );

    let added = call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "Azure storage", "subskills": [{ "name": "GZRS", "level": 0, "parent": "Redundancy", "new": true }] }),
    )
    .await;
    let names: Vec<&str> = added["subskills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|subskill| subskill["name"].as_str().unwrap())
        .collect();

    assert_eq!(names, ["Redundancy", "LRS", "GZRS"]);
}
