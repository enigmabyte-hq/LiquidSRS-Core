//! How much the tutor's tools return and keep as a learner's topics, concepts and level history
//! grow: listings and overviews stay a fixed size, and summaries agree with a plain model.

use std::collections::BTreeMap;

use app::actions::tutor::{
    KNOWN_ELSEWHERE_SHOWN, MOST_CONCEPTS, MOST_LEVEL_CHANGES_KEPT, RELATED_TOPICS_SHOWN, SKILL_MAPS_LISTED,
};
use app::models::{Concept, SubskillLevel};
use laravel::model::create;
use laravel::testing::prelude::*;
use proptest::prelude::*;
use serde_json::Value;

use crate::common::{call, learner, refused, samples, try_call};

const MASTERY: u64 = 4;

fn names(list: &Value, key: &str) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|item| item[key].as_str().unwrap().to_owned())
        .collect()
}

/// Topics as random saves leave them: each save names a few subskills and maybe a target level.
#[derive(Clone, Debug)]
struct Save {
    topic: usize,
    subskills: Vec<(usize, u64)>,
    target_level: Option<u64>,
}

fn saves() -> impl Strategy<Value = Vec<Save>> {
    let save = (
        0usize..5,
        prop::collection::vec((0usize..6, 0u64..=5), 1..5),
        prop::option::of(1u64..=5),
    )
        .prop_map(|(topic, subskills, target_level)| Save {
            topic,
            subskills,
            target_level,
        });

    prop::collection::vec(save, 1..10)
}

#[laravel::test]
async fn the_list_summarizes_every_topic_as_the_model_does(app: Application) {
    for saves in samples(saves()) {
        app.travel(2.minutes());

        let (_, token) = learner().await;
        // topic -> (subskill -> level, target level)
        let mut model: BTreeMap<usize, (BTreeMap<usize, u64>, u64)> = BTreeMap::new();

        for save in &saves {
            let subskills: Vec<Value> = save
                .subskills
                .iter()
                .map(|(subskill, level)| json!({ "name": format!("Subskill {subskill}"), "level": level, "new": true }))
                .collect();
            let mut arguments = json!({ "topic": format!("Topic {}", save.topic), "subskills": subskills });
            if let Some(target_level) = save.target_level {
                arguments["target_level"] = json!(target_level);
            }
            call(&app, &token, "tutor_state", arguments).await;

            let (levels, target) = model.entry(save.topic).or_insert_with(|| (BTreeMap::new(), MASTERY));
            levels.extend(save.subskills.iter().copied());
            *target = save.target_level.unwrap_or(*target);
        }

        let listed = call(&app, &token, "tutor_state", json!({})).await;
        let mut got: Vec<Value> = listed["topics"].as_array().unwrap().clone();
        got.sort_by_key(|topic| topic["topic"].as_str().unwrap().to_owned());
        let summary = |topic: &Value| {
            json!({
                "topic": topic["topic"],
                "subskills": topic["subskills"],
                "mastered": topic["mastered"],
                "target_level": topic["target_level"],
                "complete": topic["complete"],
            })
        };
        let expected: Vec<Value> = model
            .iter()
            .map(|(topic, (levels, target))| {
                json!({
                    "topic": format!("Topic {topic}"),
                    "subskills": levels.len(),
                    "mastered": levels.values().filter(|level| **level >= MASTERY).count(),
                    "target_level": target,
                    "complete": levels.values().all(|level| level >= target),
                })
            })
            .collect();

        assert_eq!(got.iter().map(summary).collect::<Vec<_>>(), expected, "{saves:?}");
    }
}

#[laravel::test]
async fn the_list_gives_the_latest_topics_in_full_and_every_topic_in_brief(app: Application) {
    let (_, token) = learner().await;
    let topics = SKILL_MAPS_LISTED + 3;

    for topic in 0..topics {
        app.travel(1.minutes());
        call(
            &app,
            &token,
            "tutor_state",
            json!({ "topic": format!("Topic {topic}"), "subskills": [{ "name": "One", "level": 1 }] }),
        )
        .await;
    }

    let listed = call(&app, &token, "tutor_state", json!({})).await;
    let latest: Vec<String> = (3..topics).rev().map(|topic| format!("Topic {topic}")).collect();
    let all: Vec<String> = (0..topics).rev().map(|topic| format!("Topic {topic}")).collect();

    assert_eq!(names(&listed["skill_maps"], "topic"), latest);
    assert_eq!(names(&listed["topics"], "topic"), all);
}

#[laravel::test]
async fn an_overview_names_a_few_related_topics_and_places_a_concept_is_known(app: Application) {
    let (_, token) = learner().await;
    let others = RELATED_TOPICS_SHOWN.max(KNOWN_ELSEWHERE_SHOWN) + 2;

    for topic in 0..others {
        app.travel(1.minutes());
        call(
            &app,
            &token,
            "tutor_state",
            json!({
                "topic": format!("Language {topic}"),
                "areas": ["Programming"],
                "subskills": [{ "name": format!("Closures in {topic}"), "level": topic % 6, "concept": "Closures" }],
            }),
        )
        .await;
    }

    let rust = call(
        &app,
        &token,
        "tutor_state",
        json!({
            "topic": "Rust",
            "areas": ["Programming"],
            "subskills": [
                { "name": "Closures", "level": 1, "concept": "Closures" },
                { "name": "Fn traits", "level": 1, "concept": "Closures" },
            ],
        }),
    )
    .await;

    let related = names(&rust["related"]["topics"], "topic");
    let latest: Vec<String> = (0..others)
        .rev()
        .take(RELATED_TOPICS_SHOWN)
        .map(|topic| format!("Language {topic}"))
        .collect();
    assert_eq!(related, latest);

    for subskill in rust["subskills"].as_array().unwrap() {
        let known = subskill["known_elsewhere"].as_array().unwrap();
        let levels: Vec<u64> = known.iter().map(|place| place["level"].as_u64().unwrap()).collect();
        let mut highest: Vec<u64> = (0..others as u64).map(|topic| topic % 6).collect();
        highest.sort_unstable_by(|a, b| b.cmp(a));
        highest.truncate(KNOWN_ELSEWHERE_SHOWN);

        assert_eq!(levels, highest, "{subskill}");
    }
}

#[laravel::test]
async fn a_learner_may_keep_up_to_a_thousand_concepts(app: Application) {
    let (user, token) = learner().await;

    for concept in 0..MOST_CONCEPTS - 1 {
        create!(Concept {
            user_id: user.id,
            name: format!("Concept {concept}"),
            key: format!("concept {concept}"),
        })
        .await
        .unwrap();
    }

    let save = |concept: &'static str| json!({ "topic": "Rust", "subskills": [{ "name": concept, "level": 1, "concept": concept, "new": true }] });

    call(&app, &token, "tutor_state", save("Closures")).await;
    call(&app, &token, "tutor_state", save(" closures ")).await;

    let one_more = try_call(&app, &token, "tutor_state", save("Lifetimes")).await;
    assert!(refused(&one_more), "{one_more}");
    assert!(one_more.to_string().contains("1000 concepts"), "{one_more}");

    let saved = call(&app, &token, "tutor_state", json!({ "topic": "Rust" })).await;
    assert_eq!(names(&saved["subskills"], "name"), ["Closures"]);
}

#[laravel::test]
async fn a_subskill_keeps_its_latest_level_changes(app: Application) {
    let (user, token) = learner().await;
    let changes = MOST_LEVEL_CHANGES_KEPT + 5;

    for step in 0..changes {
        // Past the minute the route's rate limit counts in.
        if step % 50 == 0 {
            app.travel(2.minutes());
        }
        call(
            &app,
            &token,
            "tutor_state",
            json!({ "topic": "Rust", "subskills": [{ "name": "Traits", "level": step % 6, "source": "review" }] }),
        )
        .await;
    }

    let kept = SubskillLevel::query()
        .filter(SubskillLevel::user_id.eq(user.id))
        .order_by(SubskillLevel::id)
        .get()
        .await
        .unwrap();
    let levels: Vec<usize> = kept.iter().map(|change| change.level as usize).collect();

    assert_eq!(levels, (5..changes).map(|step| step % 6).collect::<Vec<_>>());
}
