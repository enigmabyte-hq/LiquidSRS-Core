//! Moving a subskill, or a whole topic, to another place in any topic with revise_topics: what
//! moves keeps its levels, history, kept answers and cards, the levels above roll up again on
//! both sides, and a move the trees can't take changes nothing.

use std::collections::{BTreeMap, BTreeSet};

use app::actions::tutor::MOST_SKILL_MAPS;
use app::models::{Card, SkillMap, Subskill};
use laravel::db::Json;
use laravel::model::{create, update};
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

fn names(map: &Value) -> BTreeSet<String> {
    map["subskills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|subskill| subskill["name"].as_str().unwrap().to_owned())
        .collect()
}

fn parent_of(map: &Value, name: &str) -> Option<String> {
    let parent_id = subskill(map, name)["parent_id"].as_u64()?;
    map["subskills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|subskill| subskill["id"] == parent_id)
        .map(|parent| parent["name"].as_str().unwrap().to_owned())
}

/// Each entry of the topic's saved map, which a tutor reads back, by name with its parent.
fn entry_parents(map: &Value) -> Vec<(String, Option<String>)> {
    let mut entries: Vec<(String, Option<String>)> = map["skill_map"]["subskills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["name"].as_str().unwrap().to_owned(),
                entry["parent"]
                    .as_str()
                    .filter(|parent| !parent.is_empty())
                    .map(String::from),
            )
        })
        .collect();
    entries.sort();
    entries
}

fn message(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap_or_default()
}

fn answer(question: &str, result: &str) -> Value {
    json!({ "question": question, "answer": format!("my answer to {question}"), "result": result })
}

fn apparmor() -> Value {
    json!({
        "areas": ["Security", "Linux"],
        "notes": "Knows enforce and complain modes.",
        "keep_answers": true,
        "subskills": [
            { "name": "Profiles", "level": 0 },
            { "name": "Modes", "level": 3, "parent": "Profiles", "answers": [answer("What does complain mode do?", "right")] },
            { "name": "Rules", "level": 2, "parent": "Profiles", "requires": ["Modes"] },
            { "name": "Tooling", "level": 1, "requires": ["Profiles"] },
        ],
        "cards": [
            { "front": "What does complain mode do?", "back": "Logs what a profile would deny", "subskill": "Modes", "level": 2 },
        ],
    })
}

#[laravel::test]
async fn a_topic_moves_into_a_new_topic_with_everything_it_holds(app: Application) {
    let (user, token) = learner().await;
    let before = save(&app, &token, "AppArmor", apparmor()).await;
    let deck_id = before["skill_map"]["deck_id"].as_u64().unwrap();

    let result = revise(
        &app,
        &token,
        json!([{ "action": "move", "topic": "AppArmor", "to_topic": "Linux security" }]),
    )
    .await;
    assert_eq!(result["structuredContent"]["topics_moved"], 1, "{result}");

    assert_eq!(read(&app, &token, "AppArmor").await["skill_map"], Value::Null);
    let after = read(&app, &token, "Linux security").await;
    assert_eq!(
        names(&after),
        ["AppArmor", "Profiles", "Modes", "Rules", "Tooling"]
            .map(String::from)
            .into()
    );
    let head = subskill(&after, "AppArmor");
    assert_eq!(head["depth"], 1);
    assert_eq!(head["has_parts"], true);
    assert_eq!(head["level"], 2, "the average of its leaves, rounded down");
    assert_eq!(head["notes"], "Knows enforce and complain modes.");
    assert_eq!(parent_of(&after, "Profiles").as_deref(), Some("AppArmor"));
    assert_eq!(parent_of(&after, "Modes").as_deref(), Some("Profiles"));
    assert_eq!(subskill(&after, "Modes")["depth"], 3);

    for name in ["Profiles", "Modes", "Rules", "Tooling"] {
        let (was, is) = (subskill(&before, name), subskill(&after, name));
        assert_eq!(is["id"], was["id"], "{name} is the same subskill");
        assert_eq!(is["level"], was["level"], "{name}");
        assert_eq!(is["history"], was["history"], "{name}");
        assert_eq!(is["cards"], was["cards"], "{name}");
        assert_eq!(is["answers"], was["answers"], "{name}");
        assert_eq!(is["requires"], was["requires"], "{name}");
    }
    assert_eq!(after["skill_map"]["areas"], json!(["Security", "Linux"]));
    assert_eq!(
        after["skill_map"]["deck_id"], deck_id,
        "its cards still go in the same deck"
    );
    assert_eq!(
        SkillMap::query()
            .filter(SkillMap::user_id.eq(user.id))
            .count()
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        Card::query()
            .filter(Card::user_id.eq(user.id) & Card::subskill_id.is_not_null())
            .count()
            .await
            .unwrap(),
        1
    );

    let kept: BTreeMap<String, Option<String>> = after["skill_map"]["subskills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["name"].as_str().unwrap().to_owned(),
                entry["parent"]
                    .as_str()
                    .filter(|parent| !parent.is_empty())
                    .map(String::from),
            )
        })
        .collect();
    assert_eq!(kept["AppArmor"], None);
    assert_eq!(kept["Profiles"].as_deref(), Some("AppArmor"));
    assert_eq!(kept["Modes"].as_deref(), Some("Profiles"));
    assert_eq!(entry_parents(&after).len(), 5, "one entry each: {}", after["skill_map"]);
    let head = after["skill_map"]["subskills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "AppArmor")
        .unwrap();
    assert_eq!(head["notes"], "Knows enforce and complain modes.");

    let more = save(
        &app,
        &token,
        "Linux security",
        json!({ "subskills": [{ "name": "SELinux", "level": 0, "new": true }, { "name": "Tooling", "level": 2 }] }),
    )
    .await;
    assert_eq!(subskill(&more, "Tooling")["id"], subskill(&before, "Tooling")["id"]);
    assert_eq!(subskill(&more, "SELinux")["depth"], 1);
}

async fn deck_names(app: &Application, token: &str) -> Vec<(String, u64)> {
    call(app, token, "list_decks", json!({})).await["decks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|deck| {
            (
                deck["name"].as_str().unwrap().to_owned(),
                deck["cards"].as_u64().unwrap(),
            )
        })
        .collect()
}

fn linux() -> Value {
    json!({
        "subskills": [{ "name": "Processes", "level": 4 }, { "name": "Security", "level": 0 }],
        "cards": [{ "front": "What is a PID?", "back": "A process's number", "subskill": "Processes" }],
    })
}

#[laravel::test]
async fn a_topic_that_joins_another_puts_its_cards_in_that_topics_deck(app: Application) {
    let (_, token) = learner().await;
    let mut topic = apparmor();
    topic["cards"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "front": "Who wrote AppArmor?", "back": "Immunix" }));
    save(&app, &token, "AppArmor", topic).await;
    save(&app, &token, "Linux", linux()).await;

    let result = revise(
        &app,
        &token,
        json!([{ "action": "move", "topic": "AppArmor", "to_topic": "Linux", "under": "Security" }]),
    )
    .await;
    let moved = &result["structuredContent"];

    assert_eq!(
        (&moved["cards_moved"], &moved["decks_merged"]),
        (&json!(2), &json!(1)),
        "{result}"
    );
    assert_eq!(
        moved["carried_notes"],
        json!([{ "topic": "Linux", "subskill": "AppArmor", "notes": "Knows enforce and complain modes." }])
    );
    assert_eq!(deck_names(&app, &token).await, [("Tutor: Linux".to_owned(), 3)]);
    let after = read(&app, &token, "Linux").await;
    assert_eq!(subskill(&after, "Modes")["cards"]["total"], 1);
}

#[laravel::test]
async fn a_branch_that_joins_another_topic_takes_only_its_own_cards(app: Application) {
    let (_, token) = learner().await;
    let mut topic = apparmor();
    topic["cards"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "front": "What does aa-status show?", "back": "Loaded profiles", "subskill": "Tooling" }));
    save(&app, &token, "AppArmor", topic).await;
    save(&app, &token, "Linux", linux()).await;

    let result = revise(
        &app,
        &token,
        json!([{ "action": "move", "topic": "AppArmor", "subskill": "Profiles", "to_topic": "Linux" }]),
    )
    .await;
    let moved = &result["structuredContent"];

    assert_eq!(
        (&moved["cards_moved"], &moved["decks_merged"]),
        (&json!(1), &json!(0)),
        "{result}"
    );
    assert_eq!(moved["carried_notes"], Value::Null);
    assert_eq!(
        deck_names(&app, &token).await,
        [("Tutor: AppArmor".to_owned(), 1), ("Tutor: Linux".to_owned(), 2)]
    );
}

#[laravel::test]
async fn a_topic_keeps_a_deck_another_topic_uses(app: Application) {
    let (_, token) = learner().await;
    save(&app, &token, "AppArmor", apparmor()).await;
    // Landlock starts in AppArmor and leaves for a topic of its own, which shares AppArmor's deck.
    save(
        &app,
        &token,
        "AppArmor",
        json!({
            "subskills": [{ "name": "Landlock", "level": 1, "new": true }],
            "cards": [{ "front": "What does Landlock restrict?", "back": "A process's own access", "subskill": "Landlock" }],
        }),
    )
    .await;
    revise(
        &app,
        &token,
        json!([{ "action": "move", "topic": "AppArmor", "subskill": "Landlock", "to_topic": "Landlock sandboxing" }]),
    )
    .await;
    save(&app, &token, "Linux", linux()).await;

    let result = revise(
        &app,
        &token,
        json!([{ "action": "move", "topic": "AppArmor", "to_topic": "Linux" }]),
    )
    .await;
    let moved = &result["structuredContent"];

    assert_eq!(
        (&moved["cards_moved"], &moved["decks_merged"]),
        (&json!(1), &json!(0)),
        "{result}"
    );
    assert_eq!(
        deck_names(&app, &token).await,
        [("Tutor: AppArmor".to_owned(), 1), ("Tutor: Linux".to_owned(), 2)]
    );
}

#[laravel::test]
async fn a_topic_moves_under_a_subskill_of_a_topic_that_exists(app: Application) {
    let (_, token) = learner().await;
    save(&app, &token, "AppArmor", apparmor()).await;
    save(
        &app,
        &token,
        "Linux",
        json!({ "subskills": [{ "name": "Processes", "level": 4 }, { "name": "Security", "level": 5 }] }),
    )
    .await;

    let result = revise(
        &app,
        &token,
        json!([{ "action": "move", "topic": "AppArmor", "to_topic": "Linux", "under": "security" }]),
    )
    .await;
    assert_eq!(result["structuredContent"]["topics_moved"], 1, "{result}");

    let after = read(&app, &token, "Linux").await;
    assert_eq!(parent_of(&after, "AppArmor").as_deref(), Some("Security"));
    assert_eq!(subskill(&after, "Modes")["depth"], 4, "four levels fit");
    assert_eq!(
        subskill(&after, "Security")["level"],
        2,
        "Security rolls up from AppArmor now"
    );
    assert_eq!(subskill(&after, "Processes")["level"], 4);
    assert_eq!(
        after["skill_map"]["areas"],
        json!([]),
        "the topic it joins keeps its own areas"
    );
}

#[laravel::test]
async fn a_branch_moves_to_another_topic_and_both_roll_up_again(app: Application) {
    let (_, token) = learner().await;
    let before = save(&app, &token, "AppArmor", apparmor()).await;
    save(
        &app,
        &token,
        "Linux",
        json!({ "subskills": [{ "name": "Security", "level": 5 }, { "name": "Kernel", "level": 2, "requires": ["Security"] }] }),
    )
    .await;

    let result = revise(
        &app,
        &token,
        json!([{ "action": "move", "topic": "AppArmor", "subskill": "Rules", "to_topic": "Linux", "under": "Security" }]),
    )
    .await;
    assert_eq!(result["structuredContent"]["subskills_moved"], 1, "{result}");

    let left = read(&app, &token, "AppArmor").await;
    assert_eq!(names(&left), ["Profiles", "Modes", "Tooling"].map(String::from).into());
    assert_eq!(subskill(&left, "Profiles")["level"], 3, "only Modes is left under it");
    assert_eq!(
        subskill(&left, "Tooling")["requires"],
        json!([subskill(&before, "Profiles")["id"]])
    );
    let tooling = left["skill_map"]["subskills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "Tooling")
        .unwrap();
    assert_eq!(
        tooling["requires"],
        json!(["Profiles"]),
        "the saved map keeps what stayed"
    );

    let joined = read(&app, &token, "Linux").await;
    let rules = subskill(&joined, "Rules");
    assert_eq!(rules["id"], subskill(&before, "Rules")["id"]);
    assert_eq!(rules["history"], subskill(&before, "Rules")["history"]);
    assert_eq!(rules["requires"], json!([]), "Modes stayed behind in AppArmor");
    assert_eq!(parent_of(&joined, "Rules").as_deref(), Some("Security"));
    assert_eq!(subskill(&joined, "Security")["level"], 2);
    assert!(
        joined["skill_map"]["subskills"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry
                .get("requires")
                .and_then(Value::as_array)
                .is_none_or(|required| !required.contains(&json!("Modes"))))
    );
}

#[laravel::test]
async fn a_branch_moves_with_its_parts_answers_and_prerequisites_inside_it(app: Application) {
    let (_, token) = learner().await;
    let before = save(&app, &token, "AppArmor", apparmor()).await;

    let result = revise(
        &app,
        &token,
        json!([{ "action": "move", "topic": "AppArmor", "subskill": "Profiles", "to_topic": "Profiles in depth" }]),
    )
    .await;
    assert_eq!(
        result["structuredContent"]["subskills_moved"], 3,
        "Profiles, Modes and Rules: {result}"
    );

    let split = read(&app, &token, "Profiles in depth").await;
    assert_eq!(names(&split), ["Profiles", "Modes", "Rules"].map(String::from).into());
    assert_eq!(subskill(&split, "Profiles")["depth"], 1);
    assert_eq!(
        subskill(&split, "Rules")["requires"],
        json!([subskill(&split, "Modes")["id"]])
    );
    assert_eq!(
        subskill(&split, "Modes")["answers"],
        subskill(&before, "Modes")["answers"]
    );
    assert_eq!(subskill(&split, "Modes")["cards"]["total"], 1);
    assert_eq!(split["skill_map"]["areas"], json!(["Security", "Linux"]));

    let left = read(&app, &token, "AppArmor").await;
    assert_eq!(names(&left), ["Tooling"].map(String::from).into());
    assert_eq!(subskill(&left, "Tooling")["requires"], json!([]));
    assert_eq!(left["skill_map"]["notes"], "Knows enforce and complain modes.");
}

#[laravel::test]
async fn a_branch_moves_within_its_topic(app: Application) {
    let (_, token) = learner().await;
    save(&app, &token, "AppArmor", apparmor()).await;

    let result = revise(
        &app,
        &token,
        json!([
            { "action": "move", "topic": "AppArmor", "subskill": "Rules", "to_topic": "AppArmor", "under": "Tooling" },
            { "action": "move", "topic": "AppArmor", "subskill": "Modes", "to_topic": "AppArmor" },
        ]),
    )
    .await;
    assert_eq!(result["structuredContent"]["subskills_moved"], 2, "{result}");

    let after = read(&app, &token, "AppArmor").await;
    assert_eq!(parent_of(&after, "Rules").as_deref(), Some("Tooling"));
    assert_eq!(parent_of(&after, "Modes"), None);
    assert_eq!(
        subskill(&after, "Rules")["requires"],
        json!([subskill(&after, "Modes")["id"]])
    );
    assert_eq!(subskill(&after, "Tooling")["level"], 2, "Tooling rolls up from Rules");
    assert_eq!(subskill(&after, "Profiles")["has_parts"], false);
    let saved_level = |name: &str| {
        after["skill_map"]["subskills"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == name)
            .unwrap()["level"]
            .clone()
    };
    assert_eq!(saved_level("Tooling"), 2, "the saved map rolls up too");
    assert_eq!(
        Subskill::query()
            .filter(Subskill::name.eq("Tooling"))
            .first()
            .await
            .unwrap()
            .unwrap()
            .level,
        2,
        "and so does the stored level"
    );
    assert_eq!(
        entry_parents(&after),
        [
            ("Modes".to_owned(), None),
            ("Profiles".to_owned(), None),
            ("Rules".to_owned(), Some("Tooling".to_owned())),
            ("Tooling".to_owned(), None),
        ]
    );
}

/// A subskill the saved map has no entry for, as in a map saved by an older release, gets one in
/// the topic it joins.
#[laravel::test]
async fn a_subskill_missing_from_the_saved_map_gets_an_entry_where_it_goes(app: Application) {
    let (user, token) = learner().await;
    save(&app, &token, "AppArmor", apparmor()).await;
    save(&app, &token, "Linux", linux()).await;
    let mut map = SkillMap::query()
        .filter(SkillMap::user_id.eq(user.id) & SkillMap::topic.eq("AppArmor"))
        .first()
        .await
        .unwrap()
        .unwrap();
    let mut entries = map.subskills.0.clone();
    entries.retain(|entry| entry.name != "Tooling");
    update!(map {
        subskills: Json(entries)
    })
    .await
    .unwrap();

    let result = revise(
        &app,
        &token,
        json!([{ "action": "move", "topic": "AppArmor", "subskill": "Tooling", "to_topic": "Linux", "under": "Security" }]),
    )
    .await;
    assert_eq!(result["structuredContent"]["subskills_moved"], 1, "{result}");

    assert_eq!(
        entry_parents(&read(&app, &token, "Linux").await),
        [
            ("Processes".to_owned(), None),
            ("Security".to_owned(), None),
            ("Tooling".to_owned(), Some("Security".to_owned())),
        ]
    );
}

/// At the most topics a learner may have, a subskill can't start a topic of its own, but a whole
/// topic can move to a new name, since it leaves its old one.
#[laravel::test]
async fn a_move_to_a_new_topic_counts_toward_the_topic_limit(app: Application) {
    let (user, token) = learner().await;
    save(&app, &token, "AppArmor", apparmor()).await;
    for index in 1..MOST_SKILL_MAPS {
        create!(SkillMap {
            user: &user,
            topic: format!("Topic {index}")
        })
        .await
        .unwrap();
    }

    let branch = revise(
        &app,
        &token,
        json!([{ "action": "move", "topic": "AppArmor", "subskill": "Tooling", "to_topic": "Tools" }]),
    )
    .await;
    assert!(refused(&branch) && message(&branch).contains("up to 1000"), "{branch}");

    let whole = revise(
        &app,
        &token,
        json!([{ "action": "move", "topic": "AppArmor", "to_topic": "Linux security" }]),
    )
    .await;
    assert_eq!(whole["structuredContent"]["topics_moved"], 1, "{whole}");
    assert_eq!(
        SkillMap::query()
            .filter(SkillMap::user_id.eq(user.id))
            .count()
            .await
            .unwrap(),
        MOST_SKILL_MAPS
    );
}

#[laravel::test]
async fn a_move_the_trees_cant_take_changes_nothing(app: Application) {
    let (_, token) = learner().await;
    let (_, other) = learner().await;
    save(&app, &token, "AppArmor", apparmor()).await;
    save(
        &app,
        &token,
        "Linux",
        json!({ "subskills": [
            { "name": "One", "level": 1 },
            { "name": "Two", "level": 1, "parent": "One" },
            { "name": "Three", "level": 1, "parent": "Two" },
            { "name": "Tooling", "level": 1 },
        ] }),
    )
    .await;
    save(
        &app,
        &other,
        "Mine",
        json!({ "subskills": [{ "name": "Theirs", "level": 1 }] }),
    )
    .await;
    let before = (read(&app, &token, "AppArmor").await, read(&app, &token, "Linux").await);

    for (changes, says) in [
        (
            json!([{ "action": "move", "topic": "AppArmor", "to_topic": "AppArmor" }]),
            "into itself",
        ),
        (
            json!([{ "action": "move", "topic": "AppArmor", "subskill": "Profiles", "to_topic": "AppArmor", "under": "Rules" }]),
            "part of itself",
        ),
        (
            json!([{ "action": "move", "topic": "AppArmor", "subskill": "Tooling", "to_topic": "Linux" }]),
            "already has a subskill named \"Tooling\"",
        ),
        (
            json!([{ "action": "move", "topic": "AppArmor", "subskill": "Profiles", "to_topic": "Linux", "under": "Three" }]),
            "more than 4 levels deep",
        ),
        (
            json!([{ "action": "move", "topic": "AppArmor", "subskill": "Tooling", "to_topic": "Linux", "under": "Missing" }]),
            "no subskill named \"Missing\"",
        ),
        (
            json!([{ "action": "move", "topic": "AppArmor", "subskill": "Tooling", "to_topic": "New", "under": "Missing" }]),
            "no subskill named \"Missing\"",
        ),
        (
            json!([{ "action": "move", "topic": "AppArmor", "subskill": "Missing", "to_topic": "Linux" }]),
            "no subskill",
        ),
        (
            json!([{ "action": "move", "topic": "Mine", "to_topic": "Linux" }]),
            "no topic",
        ),
        (
            json!([
                { "action": "move", "topic": "AppArmor", "subskill": "Tooling", "to_topic": "Linux" },
                { "action": "move", "topic": "AppArmor", "to_topic": " " },
            ]),
            "Change 2",
        ),
    ] {
        let result = revise(&app, &token, changes.clone()).await;
        assert!(refused(&result), "{changes}: {result}");
        assert!(message(&result).contains(says), "{changes}: {result}");
    }

    let after = (read(&app, &token, "AppArmor").await, read(&app, &token, "Linux").await);
    assert_eq!(after.0["subskills"], before.0["subskills"]);
    assert_eq!(after.1["subskills"], before.1["subskills"]);
    assert_eq!(after.0["skill_map"]["subskills"], before.0["skill_map"]["subskills"]);
    assert_eq!(after.1["skill_map"]["subskills"], before.1["skill_map"]["subskills"]);
    assert_eq!(read(&app, &token, "New").await["skill_map"], Value::Null);
    assert_eq!(
        read(&app, &token, "Mine").await["skill_map"],
        Value::Null,
        "another learner's topic of that name isn't reachable"
    );
}

#[laravel::test]
async fn a_topic_whose_subskill_has_its_name_is_refused(app: Application) {
    let (_, token) = learner().await;
    save(
        &app,
        &token,
        "Git",
        json!({ "subskills": [{ "name": "git", "level": 1 }] }),
    )
    .await;

    let result = revise(
        &app,
        &token,
        json!([{ "action": "move", "topic": "Git", "to_topic": "Tools" }]),
    )
    .await;

    assert!(refused(&result), "{result}");
    assert!(
        message(&result).contains("already has a subskill named \"Git\""),
        "{result}"
    );
    assert_eq!(
        names(&read(&app, &token, "Git").await),
        ["git"].map(String::from).into()
    );
}

#[laravel::test]
async fn a_move_past_two_hundred_subskills_is_refused(app: Application) {
    let (_, token) = learner().await;
    let many = |prefix: &str, count: usize| {
        let subskills: Vec<Value> = (0..count)
            .map(|number| json!({ "name": format!("{prefix} {number}"), "level": 1, "new": true }))
            .collect();
        json!({ "subskills": subskills })
    };
    save(&app, &token, "Big", many("Big", 100)).await;
    save(&app, &token, "Big", many("More", 99)).await;
    save(&app, &token, "Small", many("Small", 1)).await;

    let topic = revise(
        &app,
        &token,
        json!([{ "action": "move", "topic": "Small", "to_topic": "Big" }]),
    )
    .await;
    assert!(refused(&topic), "199 + 1 + Small itself: {topic}");
    assert!(message(&topic).contains("up to 200 subskills"), "{topic}");

    let branch = revise(
        &app,
        &token,
        json!([{ "action": "move", "topic": "Small", "subskill": "Small 0", "to_topic": "Big" }]),
    )
    .await;
    assert_eq!(branch["structuredContent"]["subskills_moved"], 1, "{branch}");
}

#[derive(Clone, Debug)]
enum Step {
    /// A subskill by index, to topic 0 or 1, under a subskill by index or at the top.
    Move(usize, usize, Option<usize>),
    /// A topic, into the other one, under a subskill by index or at the top.
    MoveTopic(usize, Option<usize>),
}

const NAMES: [&str; 8] = ["A", "B", "C", "D", "E", "F", "G", "H"];
const TOPICS: [&str; 2] = ["First", "Second"];

/// Each subskill by its index in `NAMES`, with its topic, the index of its parent and its level.
type Shape = Vec<(usize, Option<usize>, u8)>;

fn steps() -> impl Strategy<Value = (Shape, Vec<Step>)> {
    // Each subskill's parent is an earlier one, so the tree is always acyclic.
    let shape = prop::collection::vec((0usize..2, any::<prop::sample::Index>(), 0u8..=5, any::<bool>()), 2..8)
        .prop_map(|picks| {
            picks
                .into_iter()
                .enumerate()
                .map(|(index, (topic, parent, level, top))| {
                    let parent = (index > 0 && !top).then(|| parent.index(index));
                    (topic, parent, level)
                })
                .collect::<Vec<_>>()
        });
    let under = prop::option::of(0usize..8);
    let step = prop_oneof![
        5 => (0usize..8, 0usize..2, under.clone()).prop_map(|(name, topic, under)| Step::Move(name, topic, under)),
        1 => (0usize..2, under).prop_map(|(topic, under)| Step::MoveTopic(topic, under)),
    ];

    (shape, prop::collection::vec(step, 1..6))
}

/// A plain model of the learner's topics: each subskill's topic, parent and own level, by name.
#[derive(Clone, Debug, Default)]
struct Model {
    subskills: BTreeMap<String, (String, Option<String>, i16)>,
    topics: BTreeSet<String>,
}

impl Model {
    fn depth(&self, name: &str) -> usize {
        match &self.subskills[name].1 {
            Some(parent) => 1 + self.depth(parent),
            None => 1,
        }
    }

    fn parts(&self, name: &str) -> Vec<String> {
        self.subskills
            .iter()
            .filter(|(_, (_, parent, _))| parent.as_deref() == Some(name))
            .map(|(part, _)| part.clone())
            .collect()
    }

    fn branch(&self, name: &str) -> Vec<String> {
        let mut branch = vec![name.to_owned()];
        for part in self.parts(name) {
            branch.extend(self.branch(&part));
        }
        branch
    }

    /// How many levels a branch has, 1 for a subskill without parts.
    fn height(&self, name: &str) -> usize {
        1 + self.parts(name).iter().map(|part| self.height(part)).max().unwrap_or(0)
    }

    fn level(&self, name: &str) -> i16 {
        let parts = self.parts(name);
        if parts.is_empty() {
            return self.subskills[name].2;
        }
        crate::common::rolled_up(&self.leaf_levels(name)) as i16
    }

    fn leaf_levels(&self, name: &str) -> Vec<i64> {
        let parts = self.parts(name);
        if parts.is_empty() {
            return vec![i64::from(self.subskills[name].2)];
        }
        parts.iter().flat_map(|part| self.leaf_levels(part)).collect()
    }

    fn in_topic(&self, topic: &str) -> Vec<String> {
        self.subskills
            .iter()
            .filter(|(_, (of, _, _))| of == topic)
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Moves a branch, or says it can't.
    fn move_branch(&mut self, name: &str, topic: &str, under: Option<&str>) -> bool {
        if !self.subskills.contains_key(name) {
            return false;
        }
        let branch = self.branch(name);
        if let Some(under) = under
            && (self.subskills.get(under).is_none_or(|(of, _, _)| of != topic)
                || branch.iter().any(|part| part == under))
        {
            return false;
        }
        if under.map_or(0, |under| self.depth(under)) + self.height(name) > 4 {
            return false;
        }
        // A subskill that loses its last part keeps the level its parts last gave it.
        if let Some(parent) = self.subskills[name].1.clone() {
            let level = self.level(&parent);
            self.subskills.get_mut(name).unwrap().1 = None;
            if self.parts(&parent).is_empty() {
                self.subskills.get_mut(&parent).unwrap().2 = level;
            }
        }
        for part in &branch {
            self.subskills.get_mut(part).unwrap().0 = topic.to_owned();
        }
        self.subskills.get_mut(name).unwrap().1 = under.map(str::to_owned);
        self.topics.insert(topic.to_owned());
        true
    }

    fn move_topic(&mut self, topic: &str, into: &str, under: Option<&str>) -> bool {
        let clashes = self
            .subskills
            .get(topic)
            .is_some_and(|(of, _, _)| of == topic || of == into);
        if !self.topics.contains(topic) || clashes {
            return false;
        }
        if let Some(under) = under
            && (self.subskills.get(under).is_none_or(|(of, _, _)| of != into))
        {
            return false;
        }
        let tops: Vec<String> = self
            .in_topic(topic)
            .into_iter()
            .filter(|name| self.subskills[name].1.is_none())
            .collect();
        let height = 1 + tops.iter().map(|top| self.height(top)).max().unwrap_or(0);
        if under.map_or(0, |under| self.depth(under)) + height > 4 {
            return false;
        }

        self.subskills
            .insert(topic.to_owned(), (into.to_owned(), under.map(str::to_owned), 0));
        for top in tops {
            self.subskills.get_mut(&top).unwrap().1 = Some(topic.to_owned());
        }
        for (of, _, _) in self.subskills.values_mut() {
            if of == topic {
                into.clone_into(of);
            }
        }
        self.topics.remove(topic);
        self.topics.insert(into.to_owned());
        true
    }
}

/// Random moves of branches and topics between two topics, each sent alone, against a plain
/// model of the trees: every subskill's topic, parent and rolled-up level agree after every call,
/// and no level history is lost.
#[laravel::test]
async fn moves_agree_with_a_model_of_the_trees(app: Application) {
    for (shape, steps) in samples(steps()) {
        app.travel(2.minutes());
        let (user, token) = learner().await;
        let mut model = Model::default();
        let mut entries: [Vec<Value>; 2] = [Vec::new(), Vec::new()];
        for (index, (topic, parent, level)) in shape.iter().enumerate() {
            let topic_name = TOPICS[*topic];
            let parent = parent
                .map(|parent| NAMES[parent].to_owned())
                .filter(|parent| model.subskills[parent].0 == topic_name && model.depth(parent) < 4);
            model.subskills.insert(
                NAMES[index].to_owned(),
                (topic_name.to_owned(), parent.clone(), i16::from(*level)),
            );
            model.topics.insert(topic_name.to_owned());
            entries[*topic].push(json!({ "name": NAMES[index], "level": level, "parent": parent.unwrap_or_default() }));
        }
        for (topic, entries) in TOPICS.iter().zip(&entries) {
            if !entries.is_empty() {
                save(&app, &token, topic, json!({ "subskills": entries })).await;
            }
        }
        let history_rows = || async {
            app::models::SubskillLevel::query()
                .filter(app::models::SubskillLevel::user_id.eq(user.id))
                .count()
                .await
                .unwrap()
        };
        let history = history_rows().await;

        for step in &steps {
            let (changes, accepted) = match step {
                Step::Move(name, topic, under) => {
                    let (name, topic, under) = (NAMES[*name], TOPICS[*topic], under.map(|under| NAMES[under]));
                    let known = model.subskills.get(name).map(|(of, _, _)| of.clone());
                    let accepted = model.move_branch(name, topic, under);
                    (
                        json!([{ "action": "move", "topic": known.as_deref().unwrap_or(TOPICS[0]), "subskill": name, "to_topic": topic, "under": under }]),
                        accepted,
                    )
                }
                Step::MoveTopic(topic, under) => {
                    let (topic, into, under) = (TOPICS[*topic], TOPICS[1 - topic], under.map(|under| NAMES[under]));
                    let accepted = model.move_topic(topic, into, under);
                    (
                        json!([{ "action": "move", "topic": topic, "to_topic": into, "under": under }]),
                        accepted,
                    )
                }
            };

            let result = revise(&app, &token, changes.clone()).await;
            assert_eq!(!refused(&result), accepted, "{changes}: {result}\n{shape:?} {steps:?}");

            let mut actual = BTreeMap::new();
            let mut listed = BTreeSet::new();
            for topic in TOPICS {
                let read = read(&app, &token, topic).await;
                if read["skill_map"].is_null() {
                    continue;
                }
                listed.insert(topic.to_owned());
                for subskill in read["subskills"].as_array().unwrap() {
                    let name = subskill["name"].as_str().unwrap().to_owned();
                    let parent = parent_of(&read, &name);
                    actual.insert(name, (topic.to_owned(), parent, subskill["level"].as_i64().unwrap()));
                }
                let kept: BTreeSet<String> = read["skill_map"]["subskills"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|entry| entry["name"].as_str().unwrap().to_owned())
                    .collect();
                assert_eq!(kept, model.in_topic(topic).into_iter().collect(), "{shape:?} {steps:?}");
            }
            let expected: BTreeMap<String, (String, Option<String>, i64)> = model
                .subskills
                .iter()
                .map(|(name, (topic, parent, _))| {
                    (
                        name.clone(),
                        (topic.clone(), parent.clone(), i64::from(model.level(name))),
                    )
                })
                .collect();
            assert_eq!(actual, expected, "{shape:?} {steps:?}");
            assert_eq!(listed, model.topics, "{shape:?} {steps:?}");
            assert_eq!(history_rows().await, history, "moves keep every level change");
            assert_eq!(
                Subskill::query()
                    .filter(Subskill::user_id.eq(user.id))
                    .count()
                    .await
                    .unwrap(),
                u64::try_from(model.subskills.len()).unwrap()
            );
        }
    }
}
