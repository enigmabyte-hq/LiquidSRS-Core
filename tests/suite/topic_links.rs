//! What ties subskills together beyond their place in a topic: several concepts on one subskill,
//! prerequisites in other topics, and `edit_subskill`, which changes both on a subskill that is
//! already there without touching its level.

use std::collections::{BTreeMap, BTreeSet};

use app::actions::Refusal;
use app::actions::cards::LONGEST_TEXT;
use app::actions::tutor::{self, MOST_CONCEPTS_PER_SUBSKILL, SubskillEdit};
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use proptest::prelude::*;
use serde_json::Value;

use crate::common::{call, learner, refused, samples, try_call};

async fn save(app: &Application, token: &str, topic: &str, subskills: Value) -> Value {
    call(
        app,
        token,
        "tutor_state",
        json!({ "topic": topic, "subskills": subskills }),
    )
    .await
}

async fn try_save(app: &Application, token: &str, topic: &str, subskills: Value) -> Value {
    try_call(
        app,
        token,
        "tutor_state",
        json!({ "topic": topic, "subskills": subskills }),
    )
    .await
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

fn message(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap_or_default()
}

#[laravel::test]
async fn a_subskill_carries_over_every_concept_it_builds_on(app: Application) {
    let (_, token) = learner().await;
    save(
        &app,
        &token,
        "Linux",
        json!([
            { "name": "Linux namespaces", "level": 4, "concept": "Namespaces" },
            { "name": "Control groups", "level": 3, "concept": "Cgroups" },
            { "name": "Capabilities", "level": 2, "concept": "Capabilities" },
        ]),
    )
    .await;

    let containers = save(
        &app,
        &token,
        "Containers",
        json!([{
            "name": "Container isolation",
            "level": 1,
            "concept": "namespaces",
            "concepts": ["cgroups", "Capabilities", "Namespaces"],
        }]),
    )
    .await;
    let isolation = subskill(&containers, "Container isolation");

    assert_eq!(isolation["concept"], "Namespaces");
    assert_eq!(isolation["concepts"], json!(["Namespaces", "Cgroups", "Capabilities"]));
    assert_eq!(
        isolation["known_elsewhere"],
        json!([
            { "concept": "Namespaces", "topic": "Linux", "subskill": "Linux namespaces", "level": 4 },
            { "concept": "Cgroups", "topic": "Linux", "subskill": "Control groups", "level": 3 },
            { "concept": "Capabilities", "topic": "Linux", "subskill": "Capabilities", "level": 2 },
        ])
    );
    let cgroups = containers["related"]["concepts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|concept| concept["name"] == "Cgroups")
        .unwrap();
    assert_eq!(cgroups["topics"], json!(["Containers", "Linux"]));

    // Left out, they stay. One `concept` replaces them, and an empty list removes them.
    let kept = save(
        &app,
        &token,
        "Containers",
        json!([{ "name": "Container isolation", "level": 2 }]),
    )
    .await;
    assert_eq!(
        subskill(&kept, "Container isolation")["concepts"],
        isolation["concepts"]
    );

    let one = save(
        &app,
        &token,
        "Containers",
        json!([{ "name": "Container isolation", "level": 2, "concept": "Cgroups" }]),
    )
    .await;
    assert_eq!(subskill(&one, "Container isolation")["concept"], "Cgroups");
    assert_eq!(subskill(&one, "Container isolation")["concepts"], Value::Null);
    assert_eq!(
        subskill(&one, "Container isolation")["known_elsewhere"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let none = save(
        &app,
        &token,
        "Containers",
        json!([{ "name": "Container isolation", "level": 2, "concepts": [] }]),
    )
    .await;
    assert_eq!(subskill(&none, "Container isolation")["concept"], Value::Null);

    let many: Vec<String> = (0..6).map(|index| format!("Concept {index}")).collect();
    let refusal = try_save(
        &app,
        &token,
        "Containers",
        json!([{ "name": "Container isolation", "level": 2, "concepts": many }]),
    )
    .await;
    assert!(
        refused(&refusal) && message(&refusal).contains("up to 5 concepts"),
        "{refusal}"
    );
}

#[laravel::test]
async fn a_subskill_waits_for_one_in_another_topic(app: Application) {
    let (_, token) = learner().await;
    let linux = save(
        &app,
        &token,
        "Linux",
        json!([
            { "name": "Namespaces", "level": 0 },
            { "name": "PID namespaces", "level": 4, "parent": "Namespaces" },
            { "name": "Mount namespaces", "level": 2, "parent": "Namespaces" },
        ]),
    )
    .await;

    let containers = save(
        &app,
        &token,
        "Containers",
        json!([
            { "name": "Container namespaces", "level": 0, "requires_elsewhere": [{ "topic": "Linux", "subskill": "namespaces" }] },
            { "name": "Images", "level": 1 },
        ]),
    )
    .await;

    assert_eq!(
        subskill(&containers, "Container namespaces")["requires_elsewhere"],
        json!([{
            "id": subskill(&linux, "Namespaces")["id"],
            "topic": "Linux",
            "subskill": "Namespaces",
            "level": 3,
            "ready": false,
        }])
    );
    assert_eq!(subskill(&containers, "Container namespaces")["requires"], json!([]));
    assert_eq!(
        containers["next"],
        subskill(&containers, "Images")["id"],
        "the lower one waits"
    );

    save(
        &app,
        &token,
        "Linux",
        json!([{ "name": "Mount namespaces", "level": 4 }]),
    )
    .await;
    let containers = read(&app, &token, "Containers").await;
    let waiting = subskill(&containers, "Container namespaces");

    assert_eq!(waiting["requires_elsewhere"][0]["ready"], true);
    assert_eq!(containers["next"], waiting["id"]);

    // Left out, the link stays; an empty list removes it.
    let kept = save(
        &app,
        &token,
        "Containers",
        json!([{ "name": "Container namespaces", "level": 1 }]),
    )
    .await;
    assert_eq!(
        subskill(&kept, "Container namespaces")["requires_elsewhere"][0]["subskill"],
        "Namespaces"
    );
    let cut = save(
        &app,
        &token,
        "Containers",
        json!([{ "name": "Container namespaces", "level": 1, "requires_elsewhere": [] }]),
    )
    .await;
    assert_eq!(
        subskill(&cut, "Container namespaces")["requires_elsewhere"],
        Value::Null
    );
}

#[laravel::test]
async fn a_prerequisite_elsewhere_must_exist_and_not_come_back_around(app: Application) {
    let (_, token) = learner().await;
    save(&app, &token, "Linux", json!([{ "name": "Namespaces", "level": 2 }])).await;
    save(&app, &token, "Containers", json!([{ "name": "Isolation", "level": 1 }])).await;
    let needing = |topic: &str, subskill: &str| json!([{ "name": "Isolation", "level": 1, "requires_elsewhere": [{ "topic": topic, "subskill": subskill }] }]);

    for (topic, subskill, said) in [
        ("BSD", "Jails", "no topic of that name"),
        ("Linux", "Jails", "no such subskill"),
        ("Containers", "Isolation", "Name it in `requires`"),
    ] {
        let refusal = try_save(&app, &token, "Containers", needing(topic, subskill)).await;
        assert!(
            refused(&refusal) && message(&refusal).contains(said),
            "{topic}: {refusal}"
        );
    }

    save(&app, &token, "Containers", needing("Linux", "Namespaces")).await;
    let before = read(&app, &token, "Linux").await;
    let around = try_save(
        &app,
        &token,
        "Linux",
        json!([{ "name": "Namespaces", "level": 5, "requires_elsewhere": [{ "topic": "Containers", "subskill": "Isolation" }] }]),
    )
    .await;

    assert!(
        refused(&around) && message(&around).contains("need itself first"),
        "{around}"
    );
    assert_eq!(read(&app, &token, "Linux").await["subskills"], before["subskills"]);

    // Around through a third topic too.
    save(
        &app,
        &token,
        "Kernel",
        json!([{ "name": "Syscalls", "level": 1, "requires_elsewhere": [{ "topic": "Containers", "subskill": "Isolation" }] }]),
    )
    .await;
    let around = try_save(
        &app,
        &token,
        "Linux",
        json!([{ "name": "Namespaces", "level": 5, "requires_elsewhere": [{ "topic": "Kernel", "subskill": "Syscalls" }] }]),
    )
    .await;

    assert!(
        refused(&around) && message(&around).contains("need itself first"),
        "{around}"
    );
    assert_eq!(read(&app, &token, "Linux").await["subskills"], before["subskills"]);
}

#[laravel::test]
async fn prerequisites_stay_when_a_subskill_moves_to_another_topic_and_back(app: Application) {
    let (_, token) = learner().await;
    save(
        &app,
        &token,
        "AppArmor",
        json!([
            { "name": "Profiles", "level": 3 },
            { "name": "Modes", "level": 2, "parent": "Profiles" },
            { "name": "Tooling", "level": 1, "requires": ["Profiles"] },
        ]),
    )
    .await;
    save(&app, &token, "Linux", json!([{ "name": "Security", "level": 0 }])).await;

    let moved = revise(
        &app,
        &token,
        json!([{ "action": "move", "topic": "AppArmor", "subskill": "Profiles", "to_topic": "Linux", "under": "Security" }]),
    )
    .await;
    assert_eq!(moved["structuredContent"]["subskills_moved"], 2, "{moved}");
    assert_eq!(moved["structuredContent"]["topics"], json!(["AppArmor", "Linux"]));

    let apparmor = read(&app, &token, "AppArmor").await;
    let tooling = subskill(&apparmor, "Tooling");
    assert_eq!(tooling["requires"], json!([]));
    assert_eq!(tooling["requires_elsewhere"][0]["topic"], "Linux");
    assert_eq!(tooling["requires_elsewhere"][0]["subskill"], "Profiles");
    assert_eq!(
        apparmor["next"],
        Value::Null,
        "Tooling waits for Profiles, which is at 2"
    );

    let joined = revise(
        &app,
        &token,
        json!([{ "action": "move", "topic": "AppArmor", "subskill": "Tooling", "to_topic": "Linux" }]),
    )
    .await;
    assert!(!refused(&joined), "{joined}");
    let linux = read(&app, &token, "Linux").await;
    let tooling = subskill(&linux, "Tooling");
    assert_eq!(tooling["requires"], json!([subskill(&linux, "Profiles")["id"]]));
    assert_eq!(tooling["requires_elsewhere"], Value::Null);

    // Under what it needs first, it would need itself: the move is refused and nothing moves.
    let under = revise(
        &app,
        &token,
        json!([{ "action": "move", "topic": "Linux", "subskill": "Tooling", "to_topic": "Linux", "under": "Modes" }]),
    )
    .await;
    assert!(refused(&under), "{under}");
    assert_eq!(read(&app, &token, "Linux").await["subskills"], linux["subskills"]);
}

#[laravel::test]
async fn an_edit_relinks_a_subskill_without_touching_its_level(app: Application) {
    let (_, token) = learner().await;
    save(
        &app,
        &token,
        "Linux",
        json!([{ "name": "Namespaces", "level": 4, "concept": "Namespaces" }, { "name": "Cgroups", "level": 3, "concept": "Cgroups" }]),
    )
    .await;
    let before = save(
        &app,
        &token,
        "Containers",
        json!([
            { "name": "Images", "level": 3, "source": "diagnostic" },
            { "name": "Isolation", "level": 2, "source": "diagnostic", "notes": "Landlock not started." },
        ]),
    )
    .await;
    app.travel(1.minute());

    let result = try_call(
        &app,
        &token,
        "revise_topics",
        json!({ "full": true, "changes": [{
            "action": "edit_subskill",
            "topic": "Containers",
            "subskill": "isolation",
            "notes": "Knows which namespaces a container gets.",
            "concepts": ["Namespaces", "Cgroups"],
            "requires": ["Images"],
            "requires_elsewhere": [{ "topic": "Linux", "subskill": "Namespaces" }, { "topic": "Linux", "subskill": "Cgroups" }],
        }] }),
    )
    .await;
    let revised = &result["structuredContent"];

    assert_eq!(revised["subskills_edited"], 1, "{result}");
    assert_eq!(revised["topics"], json!(["Containers"]));
    assert_eq!(revised["maps"][0]["skill_map"]["topic"], "Containers");
    let isolation = subskill(&revised["maps"][0], "Isolation");
    let was = subskill(&before, "Isolation");
    assert_eq!(isolation["notes"], "Knows which namespaces a container gets.");
    assert_eq!(isolation["concepts"], json!(["Namespaces", "Cgroups"]));
    assert_eq!(isolation["requires"], json!([subskill(&before, "Images")["id"]]));
    assert_eq!(
        isolation["requires_elsewhere"]
            .as_array()
            .unwrap()
            .iter()
            .map(|other| (other["subskill"].as_str().unwrap(), other["ready"].as_bool().unwrap()))
            .collect::<Vec<_>>(),
        [("Namespaces", true), ("Cgroups", false)]
    );
    for kept in ["id", "level", "diagnosed_level", "history", "mastered_at"] {
        assert_eq!(isolation[kept], was[kept], "{kept}");
    }
    assert_eq!(
        read(&app, &token, "Containers").await["subskills"],
        revised["maps"][0]["subskills"]
    );

    // What an edit leaves out stays, and the answer is small unless the map is asked for.
    let notes_only = revise(
        &app,
        &token,
        json!([{ "action": "edit_subskill", "topic": "Containers", "subskill": "Isolation", "notes": "" }]),
    )
    .await;
    assert_eq!(notes_only["structuredContent"]["maps"], Value::Null, "{notes_only}");
    let after = read(&app, &token, "Containers").await;
    assert_eq!(subskill(&after, "Isolation")["notes"], "");
    assert_eq!(subskill(&after, "Isolation")["concepts"], isolation["concepts"]);
    assert_eq!(subskill(&after, "Isolation")["requires"], isolation["requires"]);

    for (change, said) in [
        (json!({ "requires": ["Isolation"] }), "can't need itself"),
        (json!({ "requires": ["Namespaces"] }), "no subskill named"),
        (
            json!({ "requires_elsewhere": [{ "topic": "Containers", "subskill": "Images" }] }),
            "Name it in `requires`",
        ),
        (json!({}), "new notes, concepts or prerequisites"),
    ] {
        let mut change = change;
        change["action"] = json!("edit_subskill");
        change["topic"] = json!("Containers");
        change["subskill"] = json!("Isolation");
        let refusal = revise(&app, &token, json!([change])).await;
        assert!(
            refused(&refusal) && message(&refusal).contains(said),
            "{said}: {refusal}"
        );
    }
    assert_eq!(read(&app, &token, "Containers").await["subskills"], after["subskills"]);
}

/// How many subskills of one side a subskill may need first.
const MOST_REQUIRED: usize = 10;

fn entry<'a>(map: &'a Value, name: &str) -> &'a Value {
    map["skill_map"]["subskills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == name)
        .unwrap_or_else(|| panic!("no entry {name} in {map}"))
}

fn parts(count: usize) -> Vec<String> {
    (0..count).map(|index| format!("Part {index}")).collect()
}

#[laravel::test]
async fn an_edit_takes_notes_concepts_and_prerequisites_up_to_their_limits(app: Application) {
    let (_, token) = learner().await;
    let mut subskills: Vec<Value> = parts(MOST_REQUIRED + 1)
        .iter()
        .map(|name| json!({ "name": name, "level": 1 }))
        .collect();
    subskills.push(json!({ "name": "Traits", "level": 2 }));
    save(&app, &token, "Rust", json!(subskills)).await;
    save(
        &app,
        &token,
        "Go",
        json!(
            parts(MOST_REQUIRED + 1)
                .iter()
                .map(|name| json!({ "name": name, "level": 1 }))
                .collect::<Vec<_>>()
        ),
    )
    .await;
    let edit = |change: Value| {
        let mut change = change;
        change["action"] = json!("edit_subskill");
        change["topic"] = json!("Rust");
        change["subskill"] = json!("Traits");
        revise(&app, &token, json!([change]))
    };
    let elsewhere = |count: usize| {
        json!(
            parts(count)
                .iter()
                .map(|name| json!({ "topic": "Go", "subskill": name }))
                .collect::<Vec<_>>()
        )
    };
    let concepts = |count: usize| json!((0..count).map(|index| format!("Concept {index}")).collect::<Vec<_>>());

    for (change, said) in [
        (json!({ "notes": "n".repeat(LONGEST_TEXT + 1) }), "Notes may be up to"),
        (
            json!({ "concepts": concepts(MOST_CONCEPTS_PER_SUBSKILL + 1) }),
            "concepts",
        ),
        (json!({ "requires": parts(MOST_REQUIRED + 1) }), "up to 10"),
        (
            json!({ "requires_elsewhere": elsewhere(MOST_REQUIRED + 1) }),
            "up to 10",
        ),
    ] {
        let refusal = edit(change.clone()).await;
        assert!(
            refused(&refusal) && message(&refusal).contains(said),
            "{said}: {refusal}"
        );
    }
    for change in [
        json!({ "notes": "n".repeat(LONGEST_TEXT) }),
        json!({ "concepts": concepts(MOST_CONCEPTS_PER_SUBSKILL) }),
        json!({ "requires": parts(MOST_REQUIRED) }),
        json!({ "requires_elsewhere": elsewhere(MOST_REQUIRED) }),
    ] {
        let edited = edit(change.clone()).await;
        assert!(!refused(&edited), "{change}: {edited}");
    }
}

/// The topic's saved map, which a tutor reads back, follows each edit, and only on that subskill.
#[laravel::test]
async fn an_edit_rewrites_only_its_own_entry_in_the_saved_map(app: Application) {
    let (_, token) = learner().await;
    save(
        &app,
        &token,
        "Rust",
        json!([
            { "name": "Ownership", "level": 2, "concept": "Memory" },
            { "name": "Borrowing", "level": 1, "requires": ["Ownership"], "notes": "Mixes up & and &mut." },
            { "name": "Lifetimes", "level": 1 },
            { "name": "Traits", "level": 2 },
        ]),
    )
    .await;
    let before = read(&app, &token, "Rust").await;
    let edit = |change: Value| {
        let mut change = change;
        change["action"] = json!("edit_subskill");
        change["topic"] = json!("Rust");
        change["subskill"] = json!("traits");
        revise(&app, &token, json!([change]))
    };
    let others_kept = |after: &Value| {
        for name in ["Ownership", "Borrowing", "Lifetimes"] {
            assert_eq!(entry(after, name), entry(&before, name), "{name}");
        }
    };

    edit(json!({ "notes": "Knows dyn.", "concepts": ["Polymorphism", "Generics"], "requires": ["Lifetimes"] })).await;
    let after = read(&app, &token, "Rust").await;
    let traits = entry(&after, "Traits");
    assert_eq!(traits["notes"], "Knows dyn.");
    assert_eq!(traits["concept"], "Polymorphism");
    assert_eq!(traits["concepts"], json!(["Polymorphism", "Generics"]));
    assert_eq!(traits["requires"], json!(["Lifetimes"]));
    others_kept(&after);

    edit(json!({ "concepts": ["Generics"], "requires": [] })).await;
    let after = read(&app, &token, "Rust").await;
    let traits = entry(&after, "Traits");
    assert_eq!(traits["notes"], "Knows dyn.");
    assert_eq!(traits["concept"], "Generics");
    assert_eq!(
        traits.get("concepts"),
        None,
        "one concept is kept as `concept` alone: {traits}"
    );
    assert_eq!(traits.get("requires"), None, "{traits}");
    others_kept(&after);
}

/// The saved map keeps a subskill's main concept as `concept`, and the whole list as `concepts`
/// only when there are several.
#[laravel::test]
async fn a_saved_map_lists_concepts_only_when_there_are_several(app: Application) {
    let (_, token) = learner().await;
    let concepts_of = |map: &Value, name: &str| {
        let entry = entry(map, name);
        (entry["concept"].clone(), entry.get("concepts").cloned())
    };

    let saved = save(
        &app,
        &token,
        "Rust",
        json!([
            { "name": "Ownership", "level": 1, "concepts": ["Memory"] },
            { "name": "Traits", "level": 1, "concepts": ["Polymorphism", "Generics"] },
        ]),
    )
    .await;
    let map = read(&app, &token, "Rust").await;
    assert_eq!(concepts_of(&map, "Ownership"), (json!("Memory"), None), "{saved}");
    assert_eq!(
        concepts_of(&map, "Traits"),
        (json!("Polymorphism"), Some(json!(["Polymorphism", "Generics"])))
    );

    save(
        &app,
        &token,
        "Rust",
        json!([
            { "name": "Ownership", "level": 1, "concepts": ["Memory", "Aliasing"] },
            { "name": "Traits", "level": 1, "concepts": ["Generics"] },
        ]),
    )
    .await;
    let map = read(&app, &token, "Rust").await;
    assert_eq!(
        concepts_of(&map, "Ownership"),
        (json!("Memory"), Some(json!(["Memory", "Aliasing"])))
    );
    assert_eq!(concepts_of(&map, "Traits"), (json!("Generics"), None));
}

#[laravel::test]
async fn an_edit_cant_require_another_learners_subskill(app: Application) {
    let (user, token) = learner().await;
    let (_, other) = learner().await;
    let mine = save(&app, &token, "Rust", json!([{ "name": "Traits", "level": 2 }])).await;
    let theirs = save(&app, &other, "Rust", json!([{ "name": "Ownership", "level": 2 }])).await;
    let traits = subskill(&mine, "Traits")["id"].as_u64().unwrap();
    let ownership = subskill(&theirs, "Ownership")["id"].as_u64().unwrap();

    for elsewhere in [false, true] {
        let mut edit = SubskillEdit::default();
        if elsewhere {
            edit.requires_elsewhere = Some(vec![ownership]);
        } else {
            edit.requires = Some(vec![ownership]);
        }

        let error = tutor::edit_subskill(&user, traits, &edit).await.unwrap_err();
        assert!(Refusal::of(&error).is_some(), "{error}");
        assert!(error.to_string().contains("no subskill"), "{error}");
    }
    assert_eq!(
        subskill(&read(&app, &token, "Rust").await, "Traits")["requires"],
        json!([])
    );
}

const NAMES: [&str; 5] = ["A", "B", "C", "D", "E"];
const TOPICS: [&str; 2] = ["First", "Second"];

#[derive(Clone, Debug)]
enum Step {
    /// Replaces everything a subskill needs first, in its topic and the other.
    Need(usize, Vec<usize>),
    /// Moves a subskill to the top of a topic.
    Move(usize, usize),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => (0..NAMES.len(), prop::collection::vec(0..NAMES.len(), 0..3)).prop_map(|(at, others)| Step::Need(at, others)),
        1 => (0..NAMES.len(), 0..TOPICS.len()).prop_map(|(at, topic)| Step::Move(at, topic)),
    ]
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Model {
    topic: BTreeMap<&'static str, &'static str>,
    needs: BTreeMap<&'static str, BTreeSet<&'static str>>,
}

impl Model {
    /// Whether following what `from` needs comes back to it.
    fn comes_back(&self, from: &'static str) -> bool {
        let mut seen = BTreeSet::new();
        let mut ahead: Vec<&str> = self.needs.get(from).into_iter().flatten().copied().collect();

        while let Some(at) = ahead.pop() {
            if at == from {
                return true;
            }
            if seen.insert(at) {
                ahead.extend(self.needs.get(at).into_iter().flatten().copied());
            }
        }

        false
    }
}

/// What each subskill needs first, by name, read from both topics.
async fn links(app: &Application, token: &str) -> Model {
    let mut names: BTreeMap<u64, &'static str> = BTreeMap::new();
    let mut seen = Model::default();
    let mut maps = Vec::new();

    for topic in TOPICS {
        let map = read(app, token, topic).await;
        for subskill in map["subskills"].as_array().into_iter().flatten() {
            let name = NAMES.into_iter().find(|name| subskill["name"] == *name).unwrap();
            names.insert(subskill["id"].as_u64().unwrap(), name);
            seen.topic.insert(name, topic);
        }
        maps.push(map);
    }
    for map in &maps {
        for subskill in map["subskills"].as_array().into_iter().flatten() {
            let here = subskill["requires"]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| id.as_u64().unwrap());
            let elsewhere = subskill["requires_elsewhere"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|other| other["id"].as_u64().unwrap());
            let needed: BTreeSet<&str> = here.chain(elsewhere).map(|id| names[&id]).collect();

            if !needed.is_empty() {
                seen.needs.insert(names[&subskill["id"].as_u64().unwrap()], needed);
            }
        }
    }

    seen
}

/// Prerequisites set with `edit_subskill` across two topics, and subskills moved between them:
/// a set is taken exactly when no subskill would need itself first, a refusal changes nothing,
/// and a move keeps every prerequisite on both sides.
#[laravel::test]
async fn prerequisites_across_topics_agree_with_the_model(app: Application) {
    for steps in samples(prop::collection::vec(step(), 1..12)) {
        app.travel(2.minutes());

        let (_, token) = learner().await;
        let mut model = Model::default();
        for (index, name) in NAMES.into_iter().enumerate() {
            let topic = TOPICS[index % 2];
            save(
                &app,
                &token,
                topic,
                json!([{ "name": name, "level": index % 5, "new": true }]),
            )
            .await;
            model.topic.insert(name, topic);
        }

        for step in &steps {
            match step {
                Step::Need(at, others) => {
                    let name = NAMES[*at];
                    let wanted: BTreeSet<&str> = others.iter().map(|other| NAMES[*other]).collect();
                    let (here, elsewhere): (Vec<&str>, Vec<&str>) = wanted
                        .iter()
                        .partition(|other| model.topic[*other] == model.topic[name]);
                    let elsewhere: Vec<Value> = elsewhere
                        .iter()
                        .map(|other| json!({ "topic": model.topic[other], "subskill": other }))
                        .collect();
                    let result = revise(
                        &app,
                        &token,
                        json!([{
                            "action": "edit_subskill", "topic": model.topic[name], "subskill": name,
                            "requires": here, "requires_elsewhere": elsewhere,
                        }]),
                    )
                    .await;

                    let mut next = model.clone();
                    if wanted.is_empty() {
                        next.needs.remove(name);
                    } else {
                        next.needs.insert(name, wanted);
                    }
                    if next.comes_back(name) {
                        assert!(refused(&result), "{step:?} was taken in {steps:?}: {result}");
                    } else {
                        assert!(!refused(&result), "{step:?} was refused in {steps:?}: {result}");
                        model = next;
                    }
                }
                Step::Move(at, topic) => {
                    let name = NAMES[*at];
                    let result = revise(
                        &app,
                        &token,
                        json!([{ "action": "move", "topic": model.topic[name], "subskill": name, "to_topic": TOPICS[*topic] }]),
                    )
                    .await;

                    assert!(!refused(&result), "{step:?} was refused in {steps:?}: {result}");
                    model.topic.insert(name, TOPICS[*topic]);
                }
            }

            assert_eq!(links(&app, &token).await, model, "after {step:?} in {steps:?}");
        }
    }
}
