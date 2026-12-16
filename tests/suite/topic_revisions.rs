//! Renaming and deleting topics and subskills with revise_topics: names follow everywhere they
//! are used, a deleted subskill takes its parts with it, cards stay in their decks, and a call
//! makes all of its changes or none.

use std::collections::{BTreeMap, BTreeSet};

use app::models::{Card, SkillMap, Subskill};
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use proptest::prelude::*;
use serde_json::Value;

use crate::common::{call, learner, refused, samples, try_call};

async fn save(app: &Application, token: &str, topic: &str, body: Value) -> Value {
    let mut arguments = body;
    arguments["topic"] = json!(topic);
    arguments["model"] = json!("claude-opus-5-5");

    call(app, token, "tutor_state", arguments).await
}

async fn read(app: &Application, token: &str, topic: &str) -> Value {
    call(app, token, "tutor_state", json!({ "topic": topic })).await
}

async fn revise(app: &Application, token: &str, changes: Value) -> Value {
    try_call(app, token, "revise_topics", json!({ "changes": changes })).await
}

fn subskill<'a>(map: &'a Value, name: &str) -> &'a Value {
    map["subskills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|subskill| subskill["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {map}"))
}

fn names(map: &Value) -> Vec<String> {
    map["subskills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|subskill| subskill["name"].as_str().unwrap().to_owned())
        .collect()
}

fn message(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap_or_default()
}

fn rust_map() -> Value {
    json!({
        "subskills": [
            { "name": "Ownership", "level": 0 },
            { "name": "Borrowing", "level": 1, "parent": "Ownership" },
            { "name": "Lifetimes", "level": 2, "parent": "Borrowing" },
            { "name": "Moves", "level": 4, "parent": "Ownership" },
            { "name": "Traits", "level": 3, "requires": ["Borrowing"] },
        ],
        "cards": [
            { "front": "What does a borrow check?", "back": "That references outlive nothing they point to", "subskill": "Borrowing", "level": 1 },
            { "front": "What is a trait?", "back": "A set of methods a type can implement", "subskill": "Traits", "level": 2 },
        ],
    })
}

#[laravel::test]
async fn a_renamed_topic_keeps_its_map_and_its_deck(app: Application) {
    let (user, token) = learner().await;
    call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "Spanish", "cards": [{ "front": "uno", "back": "one" }] }),
    )
    .await;
    let saved = save(&app, &token, "Rust", rust_map()).await;
    let deck_id = saved["skill_map"]["deck_id"].as_u64().unwrap();

    let result = revise(
        &app,
        &token,
        json!([{ "action": "rename_topic", "topic": "Rust", "name": "Rust language" }]),
    )
    .await;

    assert_eq!(
        result["structuredContent"],
        json!({
            "topics_renamed": 1, "topics_deleted": 0, "subskills_renamed": 0, "subskills_edited": 0,
            "subskills_deleted": 0, "topics_moved": 0, "subskills_moved": 0, "cards_moved": 0, "decks_merged": 0,
            "topics": ["Rust language"],
        })
    );
    assert_eq!(read(&app, &token, "Rust").await["skill_map"], Value::Null);
    let renamed = read(&app, &token, "Rust language").await;
    assert_eq!(renamed["subskills"], saved["subskills"]);

    let more = save(
        &app,
        &token,
        "Rust language",
        json!({ "cards": [{ "front": "What is a move?", "back": "Handing over ownership", "subskill": "Moves" }] }),
    )
    .await;
    assert_eq!(
        more["skill_map"]["deck_id"], deck_id,
        "its cards still go in the same deck"
    );
    assert_eq!(
        Card::query().filter(Card::deck_id.eq(deck_id)).count().await.unwrap(),
        3
    );
    assert_eq!(
        Card::query().filter(Card::user_id.eq(user.id)).count().await.unwrap(),
        4
    );
}

#[laravel::test]
async fn a_deleted_topic_leaves_its_cards_in_their_deck(app: Application) {
    let (user, token) = learner().await;
    let (other, other_token) = learner().await;
    save(&app, &token, "Rust", rust_map()).await;
    save(
        &app,
        &token,
        "Go",
        json!({ "subskills": [{ "name": "Goroutines", "level": 1 }] }),
    )
    .await;
    save(&app, &other_token, "Rust", rust_map()).await;

    let result = revise(&app, &token, json!([{ "action": "delete_topic", "topic": "Rust" }])).await;

    assert_eq!(result["structuredContent"]["topics_deleted"], 1, "{result}");
    assert_eq!(read(&app, &token, "Rust").await["skill_map"], Value::Null);
    let listed = call(&app, &token, "tutor_state", json!({})).await;
    let topics: Vec<&str> = listed["topics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|topic| topic["topic"].as_str().unwrap())
        .collect();
    assert_eq!(topics, ["Go"]);
    let cards = Card::query().filter(Card::user_id.eq(user.id)).get().await.unwrap();
    assert_eq!(cards.len(), 2, "the cards stay");
    assert!(cards.iter().all(|card| card.subskill_id.is_none()));
    assert_eq!(
        Subskill::query()
            .filter(Subskill::user_id.eq(user.id))
            .count()
            .await
            .unwrap(),
        1,
        "only Go's"
    );
    assert_eq!(
        read(&app, &other_token, "Rust").await["subskills"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
    assert_eq!(
        Card::query()
            .filter(Card::user_id.eq(other.id) & Card::subskill_id.is_not_null())
            .count()
            .await
            .unwrap(),
        2
    );
}

#[laravel::test]
async fn a_renamed_subskill_keeps_its_history_parts_and_cards(app: Application) {
    let (_, token) = learner().await;
    let before = save(&app, &token, "Rust", rust_map()).await;
    let borrowing = subskill(&before, "Borrowing").clone();

    let result = revise(
        &app,
        &token,
        json!([{ "action": "rename_subskill", "topic": "Rust", "subskill": "borrowing", "name": "References" }]),
    )
    .await;
    assert_eq!(result["structuredContent"]["subskills_renamed"], 1, "{result}");

    let after = read(&app, &token, "Rust").await;
    assert_eq!(
        names(&after),
        ["Ownership", "References", "Lifetimes", "Moves", "Traits"],
        "it keeps its place"
    );
    let references = subskill(&after, "References");
    assert_eq!(references["id"], borrowing["id"]);
    assert_eq!(references["history"], borrowing["history"]);
    assert_eq!(references["cards"]["total"], 1);
    assert_eq!(subskill(&after, "Lifetimes")["parent_id"], borrowing["id"]);
    assert_eq!(subskill(&after, "Traits")["requires"], json!([borrowing["id"]]));
    assert_eq!(after["skill_map"]["subskills"][1]["name"], "References");
    assert_eq!(after["skill_map"]["subskills"][2]["parent"], "References");
    assert_eq!(after["skill_map"]["subskills"][4]["requires"], json!(["References"]));

    let saved = save(
        &app,
        &token,
        "Rust",
        json!({ "subskills": [{ "name": "References", "level": 3 }] }),
    )
    .await;
    assert_eq!(
        names(&saved).len(),
        5,
        "saving by the new name updates the same subskill"
    );
    assert_eq!(subskill(&saved, "References")["id"], borrowing["id"]);
}

#[laravel::test]
async fn a_deleted_subskill_takes_its_parts_and_its_parent_levels_up_again(app: Application) {
    let (user, token) = learner().await;
    save(&app, &token, "Rust", rust_map()).await;

    let result = revise(
        &app,
        &token,
        json!([{ "action": "delete_subskill", "topic": "Rust", "subskill": "Borrowing" }]),
    )
    .await;
    assert_eq!(
        result["structuredContent"]["subskills_deleted"], 2,
        "Borrowing and its part Lifetimes: {result}"
    );

    let after = read(&app, &token, "Rust").await;
    assert_eq!(names(&after), ["Ownership", "Moves", "Traits"]);
    let ownership = subskill(&after, "Ownership");
    assert_eq!(ownership["level"], 4, "only Moves is left under it");
    assert!(ownership["mastered_at"].is_string());
    assert_eq!(subskill(&after, "Traits")["requires"], json!([]));
    assert_eq!(after["skill_map"]["subskills"][0]["level"], 4);
    assert!(after["skill_map"]["subskills"][2].get("requires").is_none());
    let cards = Card::query().filter(Card::user_id.eq(user.id)).get().await.unwrap();
    assert_eq!(cards.len(), 2, "the cards stay");
    assert_eq!(cards.iter().filter(|card| card.subskill_id.is_none()).count(), 1);

    let saved = save(
        &app,
        &token,
        "Rust",
        json!({ "subskills": [{ "name": "Borrowing", "level": 0, "new": true }] }),
    )
    .await;
    assert_eq!(
        subskill(&saved, "Borrowing")["depth"],
        1,
        "a new subskill of that name starts afresh"
    );
    assert_eq!(subskill(&saved, "Borrowing")["history"].as_array().unwrap().len(), 1);
}

#[laravel::test]
async fn a_call_with_a_change_that_cant_be_made_changes_nothing(app: Application) {
    let (_, token) = learner().await;
    let (_, other) = learner().await;
    save(&app, &token, "Rust", rust_map()).await;
    save(
        &app,
        &token,
        "Go",
        json!({ "subskills": [{ "name": "Goroutines", "level": 1 }] }),
    )
    .await;
    save(
        &app,
        &other,
        "Python",
        json!({ "subskills": [{ "name": "Generators", "level": 1 }] }),
    )
    .await;
    let before = read(&app, &token, "Rust").await;

    for (changes, says) in [
        (json!([]), "between 1"),
        (
            json!([{ "action": "rename_topic", "topic": "Rust", "name": "Go" }]),
            "already",
        ),
        (
            json!([{ "action": "rename_topic", "topic": "Rust", "name": " " }]),
            "Change 1",
        ),
        (json!([{ "action": "delete_topic", "topic": "Python" }]), "no topic"),
        (
            json!([{ "action": "edit_subskill", "topic": "Rust", "subskill": "Traits", "concepts": [" "] }]),
            "Change 1 must name each",
        ),
        (
            json!([{ "action": "edit_subskill", "topic": "Rust", "subskill": "Traits", "requires": [" "] }]),
            "Change 1 must name each",
        ),
        (
            json!([{ "action": "edit_subskill", "topic": "Rust", "subskill": "Traits", "requires_elsewhere": [{ "topic": "Go", "subskill": " " }] }]),
            "Change 1 must name each",
        ),
        (
            json!([{ "action": "delete_subskill", "topic": "Rust", "subskill": "Generators" }]),
            "no subskill",
        ),
        (
            json!([{ "action": "rename_subskill", "topic": "Rust", "subskill": "Moves", "name": "traits" }]),
            "already",
        ),
        (
            json!([
                { "action": "delete_subskill", "topic": "Rust", "subskill": "Borrowing" },
                { "action": "rename_subskill", "topic": "Rust", "subskill": "Lifetimes", "name": "Regions" },
            ]),
            "Change 2",
        ),
        (
            json!([
                { "action": "rename_topic", "topic": "Rust", "name": "Rust language" },
                { "action": "delete_topic", "topic": "Rust" },
            ]),
            "Change 2",
        ),
    ] {
        let result = revise(&app, &token, changes.clone()).await;
        assert!(refused(&result), "{changes}: {result}");
        assert!(message(&result).contains(says), "{changes}: {result}");
    }

    let after = read(&app, &token, "Rust").await;
    assert_eq!(after["subskills"], before["subskills"]);
    assert_eq!(after["skill_map"]["subskills"], before["skill_map"]["subskills"]);
}

/// A call takes up to 100 changes.
#[laravel::test]
async fn a_call_takes_up_to_a_hundred_changes(app: Application) {
    let (_, token) = learner().await;
    save(&app, &token, "Rust", rust_map()).await;
    let keep_name = json!({ "action": "rename_topic", "topic": "Rust", "name": "Rust" });

    let hundred = revise(&app, &token, json!(vec![keep_name.clone(); 100])).await;
    assert_eq!(hundred["structuredContent"]["topics_renamed"], 100, "{hundred}");

    let refusal = revise(&app, &token, json!(vec![keep_name; 101])).await;
    assert!(refused(&refusal), "{refusal}");
    assert!(message(&refusal).contains("between 1 and 100"), "{refusal}");
}

#[laravel::test]
async fn revise_topics_is_marked_destructive(app: Application) {
    let (_, token) = learner().await;
    let response = app
        .post("/mcp/v1")
        .token(&token)
        .json(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
        .header("accept", "application/json, text/event-stream")
        .await;
    let tools = response.json()["result"]["tools"].clone();
    let tool = tools
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "revise_topics")
        .unwrap()
        .clone();

    assert_eq!(tool["annotations"]["destructiveHint"], true);
    assert_eq!(tool["annotations"]["readOnlyHint"], false);
}

#[derive(Clone, Debug)]
enum Step {
    Rename(usize, usize),
    Delete(usize),
    DeleteTopic,
}

const NAMES: [&str; 8] = ["A", "B", "C", "D", "E", "F", "G", "H"];

/// Each subskill by its index in `NAMES`, with the index of its parent and its level.
type Shape = Vec<(usize, Option<usize>, u8)>;

fn steps() -> impl Strategy<Value = (Shape, Vec<Step>)> {
    // Each subskill's parent is an earlier one, so the tree is always acyclic.
    let shape = prop::collection::vec((any::<prop::sample::Index>(), 0u8..=5, any::<bool>()), 2..6).prop_map(|picks| {
        picks
            .into_iter()
            .enumerate()
            .map(|(index, (parent, level, top))| {
                let parent = (index > 0 && !top).then(|| parent.index(index));
                (index, parent, level)
            })
            .collect::<Vec<_>>()
    });
    let step = prop_oneof![
        4 => (0usize..8, 0usize..8).prop_map(|(from, to)| Step::Rename(from, to)),
        4 => (0usize..8).prop_map(Step::Delete),
        1 => Just(Step::DeleteTopic),
    ];

    (shape, prop::collection::vec(step, 1..6))
}

/// A plain model of one topic: each subskill's parent and own level, by name.
#[derive(Clone, Debug, Default)]
struct Model {
    subskills: BTreeMap<String, (Option<String>, i16)>,
}

impl Model {
    fn depth(&self, name: &str) -> usize {
        match &self.subskills[name].0 {
            Some(parent) => 1 + self.depth(parent),
            None => 1,
        }
    }

    fn parts(&self, name: &str) -> Vec<String> {
        self.subskills
            .iter()
            .filter(|(_, (parent, _))| parent.as_deref() == Some(name))
            .map(|(part, _)| part.clone())
            .collect()
    }

    /// What a subskill's leaves roll up to, or its own level when it has no parts.
    fn level(&self, name: &str) -> i16 {
        let parts = self.parts(name);
        if parts.is_empty() {
            return self.subskills[name].1;
        }
        crate::common::rolled_up(&self.leaf_levels(name)) as i16
    }

    fn leaf_levels(&self, name: &str) -> Vec<i64> {
        let parts = self.parts(name);
        if parts.is_empty() {
            return vec![i64::from(self.subskills[name].1)];
        }
        parts.iter().flat_map(|part| self.leaf_levels(part)).collect()
    }

    fn remove(&mut self, name: &str) -> usize {
        // A subskill with parts keeps the level its parts last gave it.
        let kept = self.subskills[name].0.clone().map(|parent| self.level(&parent));
        let mut removed = 1;
        for part in self.parts(name) {
            removed += self.remove(&part);
        }
        if let (Some(parent), Some(level)) = (self.subskills[name].0.clone(), kept) {
            self.subskills.remove(name);
            if self.parts(&parent).is_empty() {
                self.subskills.get_mut(&parent).unwrap().1 = level;
            }
        } else {
            self.subskills.remove(name);
        }
        removed
    }

    fn rename(&mut self, from: &str, to: &str) {
        let entry = self.subskills.remove(from).unwrap();
        self.subskills.insert(to.to_owned(), entry);
        for (parent, _) in self.subskills.values_mut() {
            if parent.as_deref() == Some(from) {
                *parent = Some(to.to_owned());
            }
        }
    }
}

/// Random renames and deletes of subskills, and deletes of the whole topic, each sent alone,
/// against a plain model of the tree: names, parents and rolled-up levels agree after every call.
#[laravel::test]
async fn renames_and_deletes_agree_with_a_model_of_the_tree(app: Application) {
    for (shape, steps) in samples(steps()) {
        app.travel(2.minutes());
        let (user, token) = learner().await;
        let mut model = Model::default();
        let mut entries = Vec::new();
        for (index, parent, level) in &shape {
            let parent = parent
                .map(|parent| NAMES[parent].to_owned())
                .filter(|parent| model.depth(parent) < 4);
            model
                .subskills
                .insert(NAMES[*index].to_owned(), (parent.clone(), i16::from(*level)));
            entries.push(json!({ "name": NAMES[*index], "level": level, "parent": parent.unwrap_or_default() }));
        }
        save(&app, &token, "Topic", json!({ "subskills": entries })).await;
        let mut topic_alive = true;

        for step in &steps {
            let (changes, accepted, deleted) = match step {
                Step::Rename(from, to) => {
                    let (from, to) = (NAMES[*from], NAMES[*to]);
                    let accepted = topic_alive
                        && model.subskills.contains_key(from)
                        && (from == to || !model.subskills.contains_key(to));
                    if accepted {
                        model.rename(from, to);
                    }
                    (
                        json!([{ "action": "rename_subskill", "topic": "Topic", "subskill": from, "name": to }]),
                        accepted,
                        0,
                    )
                }
                Step::Delete(name) => {
                    let name = NAMES[*name];
                    let accepted = topic_alive && model.subskills.contains_key(name);
                    let deleted = if accepted { model.remove(name) } else { 0 };
                    (
                        json!([{ "action": "delete_subskill", "topic": "Topic", "subskill": name }]),
                        accepted,
                        deleted,
                    )
                }
                Step::DeleteTopic => {
                    let accepted = topic_alive;
                    topic_alive = false;
                    model.subskills.clear();
                    (json!([{ "action": "delete_topic", "topic": "Topic" }]), accepted, 0)
                }
            };

            let result = revise(&app, &token, changes.clone()).await;
            assert_eq!(!refused(&result), accepted, "{changes}: {result}\n{shape:?} {steps:?}");
            if accepted && deleted > 0 {
                assert_eq!(result["structuredContent"]["subskills_deleted"], deleted);
            }

            let read = read(&app, &token, "Topic").await;
            if !topic_alive {
                assert_eq!(read["skill_map"], Value::Null);
                assert!(
                    !SkillMap::query()
                        .filter(SkillMap::user_id.eq(user.id))
                        .exists()
                        .await
                        .unwrap()
                );
                continue;
            }
            let by_id: BTreeMap<u64, String> = read["subskills"]
                .as_array()
                .unwrap()
                .iter()
                .map(|subskill| {
                    (
                        subskill["id"].as_u64().unwrap(),
                        subskill["name"].as_str().unwrap().to_owned(),
                    )
                })
                .collect();
            let actual: BTreeMap<String, (Option<String>, i64)> = read["subskills"]
                .as_array()
                .unwrap()
                .iter()
                .map(|subskill| {
                    let parent = subskill["parent_id"].as_u64().map(|id| by_id[&id].clone());
                    (
                        subskill["name"].as_str().unwrap().to_owned(),
                        (parent, subskill["level"].as_i64().unwrap()),
                    )
                })
                .collect();
            let expected: BTreeMap<String, (Option<String>, i64)> = model
                .subskills
                .iter()
                .map(|(name, (parent, _))| (name.clone(), (parent.clone(), i64::from(model.level(name)))))
                .collect();
            assert_eq!(actual, expected, "{shape:?} {steps:?}");
            let kept: BTreeSet<String> = read["skill_map"]["subskills"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| entry["name"].as_str().unwrap().to_owned())
                .collect();
            assert_eq!(kept, model.subskills.keys().cloned().collect(), "{shape:?} {steps:?}");
        }
    }
}

/// Only the learner's own topics can be changed, whatever names they are asked for by.
#[laravel::test]
async fn another_learners_topics_cant_be_reached(app: Application) {
    let (_, token) = learner().await;
    let (_, other_token) = learner().await;
    save(&app, &other_token, "Rust", rust_map()).await;

    for changes in [
        json!([{ "action": "delete_topic", "topic": "Rust" }]),
        json!([{ "action": "rename_topic", "topic": "Rust", "name": "Mine" }]),
        json!([{ "action": "delete_subskill", "topic": "Rust", "subskill": "Moves" }]),
        json!([{ "action": "rename_subskill", "topic": "Rust", "subskill": "Moves", "name": "Mine" }]),
    ] {
        let result = revise(&app, &token, changes.clone()).await;
        assert!(refused(&result), "{changes}");
    }

    assert_eq!(
        read(&app, &other_token, "Rust").await["subskills"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
}
