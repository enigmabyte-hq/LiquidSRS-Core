//! Subskills with parts and prerequisites: where they sit on the map, how a level comes up from
//! the parts, what the tutor works on next, and the shapes a topic won't take.

use std::collections::BTreeSet;

use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use proptest::prelude::*;
use serde_json::Value;

use crate::common::{call, learner, refused, samples, try_call};

const TARGET: u8 = 4;
const DEEPEST: usize = 4;
const NAMES: [&str; 6] = ["A", "B", "C", "D", "E", "F"];

fn subskill<'a>(map: &'a Value, name: &str) -> &'a Value {
    map["subskills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|subskill| subskill["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {map}"))
}

fn names(map: &Value) -> Vec<&str> {
    map["subskills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|subskill| subskill["name"].as_str().unwrap())
        .collect()
}

async fn save(app: &Application, token: &str, subskills: Value) -> Value {
    call(
        app,
        token,
        "tutor_state",
        json!({ "topic": "Rust", "subskills": subskills }),
    )
    .await
}

async fn try_save(app: &Application, token: &str, subskills: Value) -> Value {
    try_call(
        app,
        token,
        "tutor_state",
        json!({ "topic": "Rust", "subskills": subskills }),
    )
    .await
}

async fn read(app: &Application, token: &str) -> Value {
    call(app, token, "tutor_state", json!({ "topic": "Rust" })).await
}

fn message(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap_or_default()
}

#[laravel::test]
async fn parts_are_listed_under_their_subskill(app: Application) {
    let (_, token) = learner().await;

    let saved = save(
        &app,
        &token,
        json!([
            { "name": "Lifetimes", "level": 1, "parent": "Borrowing" },
            { "name": "Traits", "level": 2 },
            { "name": "Borrowing", "level": 0, "parent": "ownership" },
            { "name": "Ownership", "level": 0 },
            { "name": "Moves", "level": 3, "parent": "Ownership" },
        ]),
    )
    .await;

    assert_eq!(
        names(&saved),
        ["Traits", "Ownership", "Borrowing", "Lifetimes", "Moves"]
    );

    let ownership = subskill(&saved, "Ownership");
    let borrowing = subskill(&saved, "Borrowing");
    let lifetimes = subskill(&saved, "Lifetimes");

    assert_eq!(ownership["parent_id"], Value::Null);
    assert_eq!(borrowing["parent_id"], ownership["id"]);
    assert_eq!(lifetimes["parent_id"], borrowing["id"]);
    assert_eq!(
        [&ownership["depth"], &borrowing["depth"], &lifetimes["depth"]],
        [1, 2, 3]
    );
    assert_eq!(
        [
            &ownership["has_parts"],
            &borrowing["has_parts"],
            &lifetimes["has_parts"]
        ],
        [true, true, false]
    );
    assert_eq!(read(&app, &token).await["subskills"], saved["subskills"]);
}

#[laravel::test]
async fn a_subskill_with_parts_has_the_average_level_of_its_parts(app: Application) {
    let (_, token) = learner().await;

    let saved = save(
        &app,
        &token,
        json!([
            { "name": "Ownership", "level": 5, "source": "diagnostic" },
            { "name": "Moves", "level": 4, "parent": "Ownership" },
            { "name": "Borrowing", "level": 2, "parent": "Ownership" },
        ]),
    )
    .await;
    let ownership = subskill(&saved, "Ownership");

    assert_eq!(ownership["level"], 3, "4 and 2, and the level sent for it is not kept");
    assert_eq!(ownership["diagnosed_level"], Value::Null);
    assert_eq!(ownership["history"], json!([]));
    assert_eq!(ownership["progress"], 0.75, "4 of 4 and 2 of 4");
    assert_eq!(subskill(&saved, "Moves")["progress"], 1.0);
    assert_eq!(saved["skill_map"]["subskills"][0]["level"], 3);
    assert_eq!(saved["newly_mastered"], json!(["Moves"]));
    assert_eq!(saved["complete"], false);

    let saved = save(&app, &token, json!([{ "name": "Borrowing", "level": 4 }])).await;
    let ownership = subskill(&saved, "Ownership");

    assert_eq!(ownership["level"], 4);
    assert!(ownership["mastered_at"].is_string());
    assert_eq!(saved["newly_mastered"], json!(["Borrowing", "Ownership"]));
    assert_eq!(saved["complete"], true);

    let saved = save(&app, &token, json!([{ "name": "Moves", "level": 3 }])).await;
    let ownership = subskill(&saved, "Ownership");

    assert_eq!(ownership["level"], 3);
    assert_eq!(ownership["mastered_at"], Value::Null);
    assert_eq!(saved["newly_mastered"], json!([]));
    assert_eq!(saved["complete"], false);
}

#[laravel::test]
async fn a_level_goes_up_through_every_parent(app: Application) {
    let (_, token) = learner().await;

    let saved = save(
        &app,
        &token,
        json!([
            { "name": "Ownership", "level": 0 },
            { "name": "Borrowing", "level": 0, "parent": "Ownership" },
            { "name": "Lifetimes", "level": 3, "parent": "Borrowing" },
            { "name": "Moves", "level": 5, "parent": "Ownership" },
        ]),
    )
    .await;

    assert_eq!(subskill(&saved, "Borrowing")["level"], 3);
    assert_eq!(subskill(&saved, "Ownership")["level"], 3);
    assert_eq!(subskill(&saved, "Ownership")["progress"], 0.875);
}

#[laravel::test]
async fn a_subskill_moves_back_to_the_top_with_an_empty_parent(app: Application) {
    let (_, token) = learner().await;

    save(
        &app,
        &token,
        json!([
            { "name": "Ownership", "level": 0 },
            { "name": "Moves", "level": 3, "parent": "Ownership" },
        ]),
    )
    .await;

    let kept = save(&app, &token, json!([{ "name": "Moves", "level": 3 }])).await;
    assert_eq!(subskill(&kept, "Moves")["depth"], 2, "leaving `parent` out keeps it");

    let moved = save(&app, &token, json!([{ "name": "Moves", "level": 3, "parent": " " }])).await;
    let ownership = subskill(&moved, "Ownership");

    assert_eq!(subskill(&moved, "Moves")["parent_id"], Value::Null);
    assert_eq!(ownership["has_parts"], false);
    assert_eq!(ownership["level"], 3, "it keeps the level its parts gave it");

    let rated = save(&app, &token, json!([{ "name": "Ownership", "level": 1 }])).await;
    assert_eq!(subskill(&rated, "Ownership")["level"], 1, "and is rated itself again");
}

#[laravel::test]
async fn shapes_a_topic_cannot_take_are_refused_and_nothing_is_saved(app: Application) {
    let (_, token) = learner().await;

    save(
        &app,
        &token,
        json!([
            { "name": "One", "level": 1 },
            { "name": "Two", "level": 1, "parent": "One" },
            { "name": "Three", "level": 1, "parent": "Two" },
            { "name": "Four", "level": 1, "parent": "Three" },
            { "name": "Other", "level": 1, "requires": ["Three"] },
        ]),
    )
    .await;
    let before = read(&app, &token).await;

    let cases = [
        (
            json!([{ "name": "Five", "level": 1, "parent": "Four", "new": true }]),
            "\"Five\" would be more than 4 levels deep",
        ),
        (
            json!([{ "name": "One", "level": 1, "parent": "One" }]),
            "\"One\" can't be a part of itself",
        ),
        (
            json!([{ "name": "One", "level": 1, "parent": "Three" }]),
            "part of itself",
        ),
        (
            json!([{ "name": "Other", "level": 1, "parent": "Missing" }]),
            "as its parent, which isn't on",
        ),
        (
            json!([{ "name": "Other", "level": 1, "requires": ["Missing"] }]),
            "as a prerequisite, which isn't on",
        ),
        (
            json!([{ "name": "Three", "level": 1, "requires": ["One"] }]),
            "\"Three\" can't need \"One\" first: one is a part of the other",
        ),
        (
            json!([{ "name": "One", "level": 1, "requires": ["Three"] }]),
            "one is a part of the other",
        ),
        (
            json!([{ "name": "Other", "level": 1, "requires": ["Other"] }]),
            "\"Other\" would need itself first",
        ),
        (
            json!([{ "name": "Three", "level": 1, "requires": ["Other"] }]),
            "need itself first",
        ),
        (
            json!([{ "name": "One", "level": 1, "requires": ["Other"] }]),
            "need itself first",
        ),
        (
            json!([{ "name": "New", "level": 5, "new": true }, { "name": "Other", "level": 5, "parent": "Four" }]),
            "more than 4 levels deep",
        ),
    ];

    for (subskills, reason) in cases {
        let result = try_save(&app, &token, subskills.clone()).await;

        assert!(refused(&result), "{subskills} was taken: {result}");
        assert!(message(&result).contains(reason), "{subskills}: {}", message(&result));
        assert_eq!(read(&app, &token).await, before, "{subskills} left something behind");
    }
}

#[laravel::test]
async fn a_subskill_needs_at_most_ten_others(app: Application) {
    let (_, token) = learner().await;
    let others: Vec<String> = (0..11).map(|index| format!("Part {index}")).collect();
    let mut subskills: Vec<Value> = others.iter().map(|name| json!({ "name": name, "level": 1 })).collect();

    subskills.push(json!({ "name": "Last", "level": 0, "requires": &others[..10] }));
    let saved = save(&app, &token, json!(subskills)).await;
    assert_eq!(subskill(&saved, "Last")["requires"].as_array().unwrap().len(), 10);

    let result = try_save(
        &app,
        &token,
        json!([{ "name": "Last", "level": 0, "requires": others }]),
    )
    .await;
    assert!(refused(&result));
    assert!(message(&result).contains("up to 10 others"), "{}", message(&result));
}

#[laravel::test]
async fn prerequisites_are_replaced_when_sent_and_kept_when_not(app: Application) {
    let (_, token) = learner().await;

    let saved = save(
        &app,
        &token,
        json!([
            { "name": "Moves", "level": 1 },
            { "name": "Borrowing", "level": 1 },
            { "name": "Lifetimes", "level": 0, "requires": ["moves", "Borrowing", " Moves "] },
        ]),
    )
    .await;
    let ids =
        |map: &Value, names: &[&str]| -> Value { names.iter().map(|name| subskill(map, name)["id"].clone()).collect() };

    assert_eq!(
        subskill(&saved, "Lifetimes")["requires"],
        ids(&saved, &["Moves", "Borrowing"])
    );

    let kept = save(&app, &token, json!([{ "name": "Lifetimes", "level": 1 }])).await;
    assert_eq!(
        subskill(&kept, "Lifetimes")["requires"],
        ids(&kept, &["Moves", "Borrowing"])
    );

    let replaced = save(
        &app,
        &token,
        json!([{ "name": "Lifetimes", "level": 1, "requires": ["Borrowing"] }]),
    )
    .await;
    assert_eq!(
        subskill(&replaced, "Lifetimes")["requires"],
        ids(&replaced, &["Borrowing"])
    );

    let cleared = save(
        &app,
        &token,
        json!([{ "name": "Lifetimes", "level": 1, "requires": [] }]),
    )
    .await;
    assert_eq!(subskill(&cleared, "Lifetimes")["requires"], json!([]));
}

#[laravel::test]
async fn next_is_the_lowest_part_whose_prerequisites_are_at_the_target(app: Application) {
    let (_, token) = learner().await;

    let saved = save(
        &app,
        &token,
        json!([
            { "name": "Basics", "level": 3 },
            { "name": "Ownership", "level": 0, "requires": ["Basics"] },
            { "name": "Moves", "level": 0, "parent": "Ownership" },
            { "name": "Borrowing", "level": 1, "parent": "Ownership" },
            { "name": "Traits", "level": 2 },
        ]),
    )
    .await;
    let id = |map: &Value, name: &str| subskill(map, name)["id"].clone();

    assert_eq!(
        saved["next"],
        id(&saved, "Traits"),
        "Moves is lower, but Ownership needs Basics first"
    );

    let saved = save(&app, &token, json!([{ "name": "Traits", "level": 4 }])).await;
    assert_eq!(saved["next"], id(&saved, "Basics"));

    let saved = save(&app, &token, json!([{ "name": "Basics", "level": 4 }])).await;
    assert_eq!(saved["next"], id(&saved, "Moves"));
    assert_eq!(read(&app, &token).await["next"], id(&saved, "Moves"));

    let saved = save(
        &app,
        &token,
        json!([{ "name": "Moves", "level": 5 }, { "name": "Borrowing", "level": 4 }]),
    )
    .await;
    assert_eq!(saved["next"], Value::Null);
    assert_eq!(saved["complete"], true);
}

#[laravel::test]
async fn next_is_the_first_of_the_lowest_parts_that_are_ready(app: Application) {
    let (_, token) = learner().await;

    let saved = save(
        &app,
        &token,
        json!([
            { "name": "Basics", "level": 5 },
            { "name": "Borrowing", "level": 1, "requires": ["Moves"] },
            { "name": "Moves", "level": 2, "requires": ["Basics"] },
            { "name": "Traits", "level": 2 },
        ]),
    )
    .await;
    assert_eq!(saved["next"], subskill(&saved, "Moves")["id"]);

    let saved = save(&app, &token, json!([{ "name": "Basics", "level": 3 }])).await;
    assert_eq!(
        saved["next"],
        subskill(&saved, "Traits")["id"],
        "Moves now waits for Basics"
    );
}

#[laravel::test]
async fn a_round_for_a_subskill_draws_from_its_parts_and_counts_their_cards(app: Application) {
    let (_, token) = learner().await;
    let card =
        |front: &str, subskill: &str| json!({ "front": front, "back": "Answer", "subskill": subskill, "level": 2 });

    let saved = call(
        &app,
        &token,
        "tutor_state",
        json!({
            "topic": "Rust",
            "subskills": [
                { "name": "Ownership", "level": 0 },
                { "name": "Borrowing", "level": 1, "parent": "Ownership" },
                { "name": "Lifetimes", "level": 1, "parent": "Borrowing" },
                { "name": "Traits", "level": 1 },
            ],
            "cards": [
                card("Whole", "Ownership"),
                card("Borrow", "Borrowing"),
                card("Lifetime", "Lifetimes"),
                card("Trait", "Traits"),
            ],
        }),
    )
    .await;
    let fronts = |round: &Value| -> BTreeSet<String> {
        round["cards"]
            .as_array()
            .unwrap()
            .iter()
            .map(|card| card["question"].as_str().unwrap().to_owned())
            .collect()
    };
    let round = async |name: &str| {
        let subskill_id = subskill(&saved, name)["id"].clone();
        fronts(&call(&app, &token, "get_due_cards", json!({ "subskill_id": subskill_id })).await)
    };
    let set = |fronts: &[&str]| -> BTreeSet<String> { fronts.iter().map(|front| (*front).to_owned()).collect() };

    assert_eq!(round("Ownership").await, set(&["Whole", "Borrow", "Lifetime"]));
    assert_eq!(round("Borrowing").await, set(&["Borrow", "Lifetime"]));
    assert_eq!(round("Lifetimes").await, set(&["Lifetime"]));
    assert_eq!(round("Traits").await, set(&["Trait"]));

    let totals = |name: &str| {
        let cards = &subskill(&saved, name)["cards"];
        (cards["total"].as_i64().unwrap(), cards["new"].as_i64().unwrap())
    };

    assert_eq!(totals("Ownership"), (3, 3));
    assert_eq!(totals("Borrowing"), (2, 2));
    assert_eq!(totals("Lifetimes"), (1, 1));
    assert_eq!(totals("Traits"), (1, 1));
}

#[laravel::test]
async fn retention_of_a_subskill_with_parts_counts_every_review_in_it(app: Application) {
    let (_, token) = learner().await;
    let card =
        |front: &str, subskill: &str| json!({ "front": front, "back": "Answer", "subskill": subskill, "level": 5 });

    call(
        &app,
        &token,
        "tutor_state",
        json!({
            "topic": "Rust",
            "subskills": [
                { "name": "Ownership", "level": 0 },
                { "name": "Moves", "level": 1, "parent": "Ownership" },
                { "name": "Borrowing", "level": 1, "parent": "Ownership" },
            ],
            "cards": [card("Move 1", "Moves"), card("Move 2", "Moves"), card("Move 3", "Moves"), card("Borrow", "Borrowing")],
        }),
    )
    .await;

    let round = call(&app, &token, "get_due_cards", json!({})).await;
    let reviews: Vec<Value> = round["cards"]
        .as_array()
        .unwrap()
        .iter()
        .map(|card| {
            let grade = if card["question"] == "Borrow" { "again" } else { "good" };
            json!({ "card_id": card["id"], "grade": grade })
        })
        .collect();
    call(&app, &token, "record_reviews", json!({ "reviews": reviews })).await;

    app.travel(30.days());
    let round = call(&app, &token, "get_due_cards", json!({})).await;
    let reviews: Vec<Value> = round["cards"]
        .as_array()
        .unwrap()
        .iter()
        .map(|card| {
            let grade = if card["question"] == "Borrow" { "again" } else { "good" };
            json!({ "card_id": card["id"], "grade": grade })
        })
        .collect();
    assert_eq!(reviews.len(), 4);
    call(&app, &token, "record_reviews", json!({ "reviews": reviews })).await;

    let map = read(&app, &token).await;

    assert_eq!(subskill(&map, "Moves")["cards"]["retention"], 1.0);
    assert_eq!(subskill(&map, "Borrowing")["cards"]["retention"], 0.0);
    assert_eq!(subskill(&map, "Ownership")["cards"]["retention"], 0.75);
    assert_eq!(
        subskill(&map, "Ownership")["cards"]["lapses"],
        subskill(&map, "Borrowing")["cards"]["lapses"]
    );
}

#[laravel::test]
async fn cards_of_a_subskill_with_parts_are_credited_when_its_parts_pass_them(app: Application) {
    let (_, token) = learner().await;

    call(
        &app,
        &token,
        "tutor_state",
        json!({
            "topic": "Rust",
            "subskills": [
                { "name": "Ownership", "level": 0 },
                { "name": "Moves", "level": 1, "parent": "Ownership" },
                { "name": "Borrowing", "level": 3, "parent": "Ownership" },
            ],
            "cards": [
                { "front": "Easy", "back": "Answer", "subskill": "Ownership", "level": 2 },
                { "front": "Hard", "back": "Answer", "subskill": "Ownership", "level": 4 },
            ],
        }),
    )
    .await;

    let saved = save(&app, &token, json!([{ "name": "Borrowing", "level": 5 }])).await;
    assert_eq!(saved["cards_credited"], 0, "Moves holds Ownership at 1");

    let saved = save(&app, &token, json!([{ "name": "Moves", "level": 3 }])).await;
    assert_eq!(saved["cards_credited"], 1);
    assert_eq!(subskill(&saved, "Ownership")["cards"]["new"], 1);
}

#[laravel::test]
async fn parts_not_started_leave_a_subskill_the_level_its_other_parts_earned(app: Application) {
    let (_, token) = learner().await;

    let saved = save(
        &app,
        &token,
        json!([
            { "name": "Security modules", "level": 0 },
            { "name": "AppArmor", "level": 5, "parent": "Security modules" },
            { "name": "Landlock", "level": 0, "parent": "Security modules" },
            { "name": "SELinux", "level": 0, "parent": "Security modules" },
            { "name": "Filesystems", "level": 0 },
            { "name": "Inodes", "level": 5, "parent": "Filesystems" },
            { "name": "Journals", "level": 5, "parent": "Filesystems" },
            { "name": "Mounts", "level": 2, "parent": "Filesystems" },
        ]),
    )
    .await;

    assert_eq!(subskill(&saved, "Security modules")["level"], 1, "5, 0 and 0");
    let filesystems = subskill(&saved, "Filesystems");
    assert_eq!(
        filesystems["level"], 3,
        "5, 5 and 2 average 4, and one part is below it"
    );
    assert_eq!(filesystems["mastered_at"], Value::Null);
    assert_eq!(saved["newly_mastered"], json!(["AppArmor", "Inodes", "Journals"]));

    let saved = save(&app, &token, json!([{ "name": "Mounts", "level": 4 }])).await;
    assert_eq!(subskill(&saved, "Filesystems")["level"], 4);
    assert_eq!(saved["newly_mastered"], json!(["Mounts", "Filesystems"]));
    assert_eq!(read(&app, &token).await["subskills"], saved["subskills"]);
}

#[laravel::test]
async fn the_topic_list_counts_the_subskills_that_hold_levels(app: Application) {
    let (_, token) = learner().await;

    save(
        &app,
        &token,
        json!([
            { "name": "Ownership", "level": 0 },
            { "name": "Moves", "level": 4, "parent": "Ownership" },
            { "name": "Borrowing", "level": 5, "parent": "Ownership" },
            { "name": "Traits", "level": 2 },
        ]),
    )
    .await;

    let listed = call(&app, &token, "tutor_state", json!({})).await;
    let topic = &listed["topics"][0];

    assert_eq!(
        [&topic["subskills"], &topic["mastered"]],
        [3, 2],
        "Ownership is counted through its parts: {topic}"
    );
    assert_eq!(topic["complete"], false);

    save(&app, &token, json!([{ "name": "Traits", "level": 4 }])).await;
    let listed = call(&app, &token, "tutor_state", json!({})).await;

    assert_eq!(listed["topics"][0]["complete"], true);
}

#[laravel::test]
async fn parts_and_prerequisites_stay_within_their_topic(app: Application) {
    let (_, token) = learner().await;

    call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "PHP", "subskills": [{ "name": "Closures", "level": 3 }] }),
    )
    .await;

    for link in [json!({ "parent": "Closures" }), json!({ "requires": ["Closures"] })] {
        let mut entry = json!({ "name": "Traits", "level": 1 });
        entry.as_object_mut().unwrap().extend(link.as_object().unwrap().clone());

        let result = try_save(&app, &token, json!([entry])).await;
        assert!(refused(&result), "{entry} was taken: {result}");
    }
}

#[derive(Clone, Debug)]
struct Report {
    name: &'static str,
    level: u8,
    /// `Some("")` moves it to the top.
    parent: Option<&'static str>,
    requires: Option<Vec<&'static str>>,
}

#[derive(Clone, Debug, PartialEq)]
struct Node {
    name: &'static str,
    level: u8,
    parent: Option<&'static str>,
    requires: Vec<&'static str>,
}

/// The topic as the tests expect it, in the order its subskills were first sent.
#[derive(Clone, Debug, Default, PartialEq)]
struct Model(Vec<Node>);

impl Model {
    fn node(&self, name: &str) -> &Node {
        self.0.iter().find(|node| node.name == name).unwrap()
    }

    fn parts(&self, name: &str) -> Vec<&'static str> {
        self.0
            .iter()
            .filter(|node| node.parent == Some(name))
            .map(|node| node.name)
            .collect()
    }

    /// The names from a subskill up to the top, or `None` when its parents loop.
    fn line(&self, name: &'static str) -> Option<Vec<&'static str>> {
        let mut line = vec![name];

        while let Some(parent) = self.node(line[line.len() - 1]).parent {
            if line.contains(&parent) {
                return None;
            }
            line.push(parent);
        }

        Some(line)
    }

    /// Whether every subskill can be reached before itself: what a subskill needs first is its
    /// parts, its prerequisites and those of its parents.
    fn is_kept(&self) -> bool {
        let Some(lines) = self
            .0
            .iter()
            .map(|node| self.line(node.name))
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        if lines.iter().any(|line| line.len() > DEEPEST) {
            return false;
        }

        let at = |name: &str| self.0.iter().position(|node| node.name == name).unwrap();
        let count = self.0.len();
        let mut needs = vec![vec![false; count]; count];

        for (node, line) in self.0.iter().zip(&lines) {
            for part in self.parts(node.name) {
                needs[at(node.name)][at(part)] = true;
            }
            for &above in line {
                for &required in &self.node(above).requires {
                    let required_line = &lines[at(required)];
                    if required == node.name || line.contains(&required) || required_line.contains(&node.name) {
                        return false;
                    }
                    needs[at(node.name)][at(required)] = true;
                }
            }
        }

        for through in 0..count {
            for from in 0..count {
                for to in 0..count {
                    needs[from][to] |= needs[from][through] && needs[through][to];
                }
            }
        }

        (0..count).all(|node| !needs[node][node])
    }

    /// The model after a report, or `None` when the report is refused.
    fn after(&self, report: &Report) -> Option<Model> {
        let mut next = self.clone();
        let is_known = |model: &Model, name: &str| model.0.iter().any(|node| node.name == name);

        if !is_known(&next, report.name) {
            next.0.push(Node {
                name: report.name,
                level: 0,
                parent: None,
                requires: Vec::new(),
            });
        }
        let at = next.0.iter().position(|node| node.name == report.name).unwrap();

        if let Some(parent) = report.parent {
            if !parent.is_empty() && !is_known(&next, parent) {
                return None;
            }
            next.0[at].parent = Some(parent).filter(|parent| !parent.is_empty());
        }
        if let Some(requires) = &report.requires {
            if requires.iter().any(|required| !is_known(&next, required)) {
                return None;
            }
            let mut distinct = Vec::new();
            for &required in requires {
                if !distinct.contains(&required) {
                    distinct.push(required);
                }
            }
            next.0[at].requires = distinct;
        }
        if !next.is_kept() {
            return None;
        }

        if next.parts(report.name).is_empty() {
            next.0[at].level = report.level.min(5);
        }
        next.roll_up();

        Some(next)
    }

    fn roll_up(&mut self) {
        for depth in (1..=DEEPEST).rev() {
            for at in 0..self.0.len() {
                let name = self.0[at].name;
                if self.line(name).unwrap().len() != depth {
                    continue;
                }
                if !self.parts(name).is_empty() {
                    let leaves: Vec<i64> = self
                        .leaves(name)
                        .iter()
                        .map(|leaf| i64::from(self.node(leaf).level))
                        .collect();
                    self.0[at].level = crate::common::rolled_up(&leaves) as _;
                }
            }
        }
    }

    fn in_order(&self) -> Vec<&'static str> {
        fn under(model: &Model, parent: Option<&'static str>, order: &mut Vec<&'static str>) {
            for node in model.0.iter().filter(|node| node.parent == parent) {
                order.push(node.name);
                under(model, Some(node.name), order);
            }
        }

        let mut order = Vec::new();
        under(self, None, &mut order);
        order
    }

    fn leaves(&self, name: &'static str) -> Vec<&'static str> {
        self.0
            .iter()
            .filter(|node| self.parts(node.name).is_empty() && self.line(node.name).unwrap().contains(&name))
            .map(|node| node.name)
            .collect()
    }

    fn progress(&self, name: &'static str) -> f64 {
        let leaves = self.leaves(name);
        let reached: f64 = leaves
            .iter()
            .map(|leaf| f64::from(self.node(leaf).level.min(TARGET)) / f64::from(TARGET))
            .sum();

        reached / leaves.len() as f64
    }

    fn next(&self) -> Option<&'static str> {
        let below: Vec<&Node> = self
            .in_order()
            .into_iter()
            .map(|name| self.node(name))
            .filter(|node| self.parts(node.name).is_empty() && node.level < TARGET)
            .collect();
        let is_ready = |node: &&&Node| {
            self.line(node.name)
                .unwrap()
                .iter()
                .flat_map(|above| self.node(above).requires.iter())
                .all(|required| self.node(required).level >= TARGET)
        };
        let lowest = |nodes: Vec<&&Node>| {
            let level = nodes.iter().map(|node| node.level).min()?;
            nodes.into_iter().find(|node| node.level == level).map(|node| node.name)
        };

        lowest(below.iter().filter(is_ready).collect())
    }

    fn json(&self) -> Value {
        let subskills: Vec<Value> = self
            .in_order()
            .into_iter()
            .map(|name| {
                let node = self.node(name);
                json!({
                    "name": name,
                    "level": node.level,
                    "parent": node.parent,
                    "depth": self.line(name).unwrap().len(),
                    "has_parts": !self.parts(name).is_empty(),
                    "requires": node.requires,
                    "progress": self.progress(name),
                })
            })
            .collect();

        json!({ "subskills": subskills, "next": self.next() })
    }
}

/// The parts of a map the model predicts, with ids turned back into names.
fn comparable(map: &Value) -> Value {
    let listed = map["subskills"].as_array().unwrap();
    let name = |id: &Value| {
        listed
            .iter()
            .find(|subskill| &subskill["id"] == id)
            .map_or(Value::Null, |subskill| subskill["name"].clone())
    };
    let subskills: Vec<Value> = listed
        .iter()
        .map(|subskill| {
            json!({
                "name": subskill["name"],
                "level": subskill["level"],
                "parent": name(&subskill["parent_id"]),
                "depth": subskill["depth"],
                "has_parts": subskill["has_parts"],
                "requires": subskill["requires"].as_array().unwrap().iter().map(name).collect::<Vec<_>>(),
                "progress": subskill["progress"],
            })
        })
        .collect();

    json!({ "subskills": subskills, "next": name(&map["next"]) })
}

fn report() -> impl Strategy<Value = Report> {
    let name = || prop::sample::select(NAMES.to_vec());
    let parent = prop_oneof![
        3 => Just(None),
        1 => Just(Some("")),
        4 => name().prop_map(Some),
    ];
    let requires = prop_oneof![
        3 => Just(None),
        2 => prop::collection::vec(name(), 0..3).prop_map(Some),
    ];

    (name(), 0u8..=6, parent, requires).prop_map(|(name, level, parent, requires)| Report {
        name,
        level,
        parent,
        requires,
    })
}

#[laravel::test]
async fn the_shape_of_a_topic_agrees_with_the_model(app: Application) {
    for reports in samples(prop::collection::vec(report(), 1..14)) {
        app.travel(1.minutes());

        let (_, token) = learner().await;
        let mut model = Model::default();
        let mut taken = 0;

        for report in &reports {
            let mut entry = json!({ "name": report.name, "level": report.level, "new": true });
            if let Some(parent) = report.parent {
                entry["parent"] = json!(parent);
            }
            if let Some(requires) = &report.requires {
                entry["requires"] = json!(requires);
            }

            let result = try_save(&app, &token, json!([entry])).await;

            match model.after(report) {
                Some(next) => {
                    assert_eq!(
                        result["isError"], false,
                        "{report:?} was refused in {reports:#?}: {result}"
                    );
                    assert_eq!(
                        comparable(&result["structuredContent"]),
                        next.json(),
                        "{report:?} in {reports:#?}"
                    );
                    model = next;
                    taken += 1;
                }
                None => assert!(refused(&result), "{report:?} was taken in {reports:#?}: {result}"),
            }

            if taken > 0 {
                assert_eq!(
                    comparable(&read(&app, &token).await),
                    model.json(),
                    "after {report:?} in {reports:#?}"
                );
            }
        }
    }
}

#[laravel::test]
async fn a_topic_is_complete_exactly_when_every_part_is_at_the_target(app: Application) {
    let levels = prop::collection::vec((prop::sample::select(NAMES.to_vec()), 0u8..=5), 1..12);

    for levels in samples(levels) {
        app.travel(1.minutes());

        let (_, token) = learner().await;
        let mut model = Model::default();

        save(
            &app,
            &token,
            json!([
                { "name": "A", "level": 0 },
                { "name": "B", "level": 0, "parent": "A" },
                { "name": "C", "level": 0, "parent": "B" },
                { "name": "D", "level": 0, "parent": "A" },
                { "name": "E", "level": 0 },
            ]),
        )
        .await;
        for (name, parent) in [
            ("A", None),
            ("B", Some("A")),
            ("C", Some("B")),
            ("D", Some("A")),
            ("E", None),
        ] {
            model = model
                .after(&Report {
                    name,
                    level: 0,
                    parent,
                    requires: None,
                })
                .unwrap();
        }

        for &(name, level) in &levels {
            let Some(next) = model.after(&Report {
                name,
                level,
                parent: None,
                requires: None,
            }) else {
                unreachable!("levels alone are never refused");
            };
            let saved = save(&app, &token, json!([{ "name": name, "level": level, "new": true }])).await;
            let every_part_at_target = next
                .0
                .iter()
                .filter(|node| next.parts(node.name).is_empty())
                .all(|node| node.level >= TARGET);

            assert_eq!(saved["complete"], every_part_at_target, "{levels:?}");
            assert_eq!(saved["next"].is_null(), every_part_at_target, "{levels:?}");
            assert_eq!(comparable(&saved), next.json(), "{levels:?}");
            model = next;
        }
    }
}
