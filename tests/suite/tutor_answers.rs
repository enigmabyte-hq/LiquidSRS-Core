//! A learner's answers in a session: kept only once they choose to, with the subskill they were
//! asked about, the latest of each, and gone again when they choose not to.

use std::collections::BTreeMap;

use app::models::{LearnerChoice, SkillMap, Subskill, SubskillAnswer, User};
use app::support::database_scope;
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use proptest::prelude::*;
use serde_json::Value;

use crate::common::{call, learner, refused, samples, try_call};

const KEPT: usize = 50;
const SHOWN: usize = 10;

fn subskill<'a>(map: &'a Value, name: &str) -> &'a Value {
    map["subskills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|subskill| subskill["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {map}"))
}

fn counts(subskill: &Value) -> [i64; 3] {
    ["right", "partly", "wrong"].map(|result| subskill["answers"][result].as_i64().unwrap())
}

fn questions(subskill: &Value) -> Vec<&str> {
    subskill["answers"]["recent"]
        .as_array()
        .unwrap()
        .iter()
        .map(|answer| answer["question"].as_str().unwrap())
        .collect()
}

fn answer(question: &str, result: &str) -> Value {
    json!({ "question": question, "answer": format!("my answer to {question}"), "result": result })
}

async fn save(app: &Application, token: &str, arguments: Value) -> Value {
    let mut sent = json!({ "topic": "Rust" });
    sent.as_object_mut()
        .unwrap()
        .extend(arguments.as_object().unwrap().clone());

    call(app, token, "tutor_state", sent).await
}

async fn read(app: &Application, token: &str) -> Value {
    call(app, token, "tutor_state", json!({ "topic": "Rust" })).await
}

#[laravel::test]
async fn nothing_is_kept_until_the_learner_chooses_to(app: Application) {
    let (_, token) = learner().await;
    let (_, another) = learner().await;

    assert_eq!(read(&app, &token).await["keep_answers"], "ask", "before a topic exists");

    let moves = json!([{ "name": "Moves", "level": 2, "answers": [answer("What moves?", "wrong")] }]);
    let saved = save(&app, &token, json!({ "subskills": moves })).await;

    assert_eq!(saved["keep_answers"], "ask");
    assert_eq!(saved["answers_saved"], 0);
    assert_eq!(counts(subskill(&saved, "Moves")), [0, 0, 0]);
    assert!(questions(subskill(&saved, "Moves")).is_empty());

    let saved = save(&app, &token, json!({ "keep_answers": true, "subskills": moves })).await;

    assert_eq!(saved["keep_answers"], "on");
    assert_eq!(saved["answers_saved"], 1);
    assert_eq!(counts(subskill(&saved, "Moves")), [0, 0, 1]);
    assert_eq!(read(&app, &token).await["keep_answers"], "on");

    let php = call(&app, &token, "tutor_state", json!({ "topic": "PHP" })).await;
    assert_eq!(php["keep_answers"], "on", "the choice holds for every topic");

    let theirs = call(&app, &another, "tutor_state", json!({ "topic": "Rust" })).await;
    assert_eq!(theirs["keep_answers"], "ask", "and for this learner only");
}

#[laravel::test]
async fn kept_answers_come_back_with_their_subskill(app: Application) {
    let (_, token) = learner().await;

    save(&app, &token, json!({ "keep_answers": true })).await;
    save(
        &app,
        &token,
        json!({ "subskills": [
            { "name": "Moves", "level": 2, "new": true, "answers": [
                { "question": "  What happens to `a` after `let b = a;`?  ", "answer": " It is copied ", "result": "wrong" },
                answer("And for an i32?", "right"),
            ] },
            { "name": "Traits", "level": 1, "new": true, "answers": [{ "question": "What is a trait?", "result": "partly" }] },
        ] }),
    )
    .await;
    let saved = save(
        &app,
        &token,
        json!({ "subskills": [{ "name": "moves", "level": 3, "answers": [answer("Why can't `a` be used?", "right")] }] }),
    )
    .await;
    let moves = subskill(&saved, "Moves");

    assert_eq!(saved["answers_saved"], 1);
    assert_eq!(counts(moves), [2, 0, 1]);
    assert_eq!(
        questions(moves),
        [
            "What happens to `a` after `let b = a;`?",
            "And for an i32?",
            "Why can't `a` be used?"
        ],
        "oldest first"
    );
    assert_eq!(moves["answers"]["recent"][0]["answer"], "It is copied");
    assert_eq!(moves["answers"]["recent"][0]["result"], "wrong");
    assert!(moves["answers"]["recent"][0]["at"].is_string());

    let traits = subskill(&saved, "Traits");

    assert_eq!(counts(traits), [0, 1, 0]);
    assert_eq!(traits["answers"]["recent"][0]["answer"], "");
    assert_eq!(read(&app, &token).await["subskills"], saved["subskills"]);
    assert!(
        !saved["skill_map"].to_string().contains("What is a trait?"),
        "answers aren't copied into the map's own list"
    );
}

#[laravel::test]
async fn answers_stay_with_a_subskill_that_gets_parts_and_count_toward_it(app: Application) {
    let (_, token) = learner().await;

    save(
        &app,
        &token,
        json!({ "keep_answers": true, "subskills": [
            { "name": "Ownership", "level": 2, "answers": [answer("Who owns the string?", "wrong")] },
        ] }),
    )
    .await;
    let saved = save(
        &app,
        &token,
        json!({ "subskills": [
            { "name": "Moves", "level": 2, "new": true, "parent": "Ownership", "answers": [answer("m1", "right"), answer("m2", "partly")] },
            { "name": "Borrowing", "level": 1, "new": true, "parent": "Ownership", "answers": [answer("b1", "right")] },
            { "name": "Lifetimes", "level": 0, "new": true, "parent": "Borrowing", "answers": [answer("l1", "wrong")] },
        ] }),
    )
    .await;

    let ownership = subskill(&saved, "Ownership");
    assert_eq!(counts(ownership), [2, 1, 2], "its own and its parts'");
    assert_eq!(
        questions(ownership),
        ["Who owns the string?"],
        "what was asked before the split"
    );
    assert_eq!(counts(subskill(&saved, "Borrowing")), [1, 0, 1]);
    assert_eq!(questions(subskill(&saved, "Borrowing")), ["b1"]);
    assert_eq!(counts(subskill(&saved, "Lifetimes")), [0, 0, 1]);

    let moved = save(
        &app,
        &token,
        json!({ "subskills": [{ "name": "Lifetimes", "level": 0, "parent": "" }] }),
    )
    .await;

    assert_eq!(questions(subskill(&moved, "Lifetimes")), ["l1"]);
    assert_eq!(counts(subskill(&moved, "Ownership")), [2, 1, 1]);
}

#[laravel::test]
async fn choosing_not_to_keep_answers_removes_them_everywhere(app: Application) {
    let (user, token) = learner().await;
    let (_, another) = learner().await;
    let moves = json!([{ "name": "Moves", "level": 2, "answers": [answer("q", "right")] }]);

    save(&app, &token, json!({ "keep_answers": true, "subskills": moves })).await;
    save(&app, &another, json!({ "keep_answers": true, "subskills": moves })).await;
    call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "PHP", "subskills": [{ "name": "Closures", "level": 1, "answers": [answer("c", "wrong")] }] }),
    )
    .await;

    let saved = call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "PHP", "keep_answers": false, "subskills": [
            { "name": "Closures", "level": 2, "answers": [answer("c2", "right")] },
        ] }),
    )
    .await;

    assert_eq!(saved["keep_answers"], "off");
    assert_eq!(saved["answers_saved"], 0);
    assert_eq!(subskill(&saved, "Closures")["level"], 2, "the rest of the save stands");

    let kept = database_scope::within(Some(&user), async || SubskillAnswer::all().await)
        .await
        .unwrap();
    assert!(kept.is_empty());
    assert_eq!(counts(subskill(&read(&app, &token).await, "Moves")), [0, 0, 0]);
    assert_eq!(counts(subskill(&read(&app, &another).await, "Moves")), [1, 0, 0]);

    let again = save(&app, &token, json!({ "keep_answers": true, "subskills": moves })).await;
    assert_eq!(
        counts(subskill(&again, "Moves")),
        [1, 0, 0],
        "and they can choose again"
    );
}

#[laravel::test]
async fn each_subskill_keeps_its_latest_answers(app: Application) {
    let (_, token) = learner().await;
    let batch = |from: usize| -> Vec<Value> { (from..from + 20).map(|n| answer(&format!("q{n}"), "right")).collect() };

    save(&app, &token, json!({ "keep_answers": true })).await;
    for from in [0, 20, 40] {
        save(
            &app,
            &token,
            json!({ "subskills": [{ "name": "Moves", "level": 2, "new": true, "answers": batch(from) }] }),
        )
        .await;
    }

    let map = read(&app, &token).await;
    let moves = subskill(&map, "Moves");

    assert_eq!(counts(moves), [KEPT as i64, 0, 0]);
    assert_eq!(questions(moves).len(), SHOWN);
    assert_eq!(questions(moves).first(), Some(&"q50"));
    assert_eq!(questions(moves).last(), Some(&"q59"));
}

#[laravel::test]
async fn answers_that_are_too_long_too_many_or_unreadable_are_refused(app: Application) {
    let (_, token) = learner().await;
    let with = |answers: Value| json!({ "topic": "Rust", "keep_answers": true, "subskills": [{ "name": "Moves", "level": 2, "answers": answers }] });
    let fits = json!([{ "question": "q".repeat(500), "answer": "é".repeat(1_000), "result": "right" }]);

    for unfit in [
        json!([{ "question": "q".repeat(501), "answer": "a", "result": "right" }]),
        json!([{ "question": "q", "answer": "a".repeat(1_001), "result": "right" }]),
        json!([{ "question": "  ", "answer": "a", "result": "right" }]),
        json!([{ "question": "q", "answer": "a", "result": "almost" }]),
        json!((0..21).map(|n| answer(&format!("q{n}"), "right")).collect::<Vec<_>>()),
    ] {
        let result = try_call(&app, &token, "tutor_state", with(unfit.clone())).await;
        assert!(refused(&result), "{unfit}: {result}");
    }

    let nothing = call(&app, &token, "tutor_state", json!({ "topic": "Rust" })).await;
    assert_eq!(nothing["keep_answers"], "ask", "a refused save chooses nothing");
    assert_eq!(nothing["skill_map"], Value::Null);

    let saved = call(&app, &token, "tutor_state", with(fits)).await;
    assert_eq!(saved["answers_saved"], 1);
}

fn app_with_a_tutor_limit() -> Application {
    app::testing::configure()
        .with_envs([("MOST_TUTOR_BYTES_PER_LEARNER", "120")])
        .create()
}

#[laravel::test(app = app_with_a_tutor_limit)]
async fn kept_answers_count_toward_what_a_learners_topics_may_hold(app: Application) {
    let (_, token) = learner().await;
    let with = |question: String| {
        json!({ "topic": "T", "keep_answers": true, "subskills": [
            { "name": "S", "level": 1, "answers": [{ "question": question, "answer": "a".repeat(19), "result": "right" }] },
        ] })
    };

    let over = try_call(&app, &token, "tutor_state", with("q".repeat(101))).await;
    assert!(refused(&over), "1 + 101 + 19 bytes: {over}");
    assert!(over.to_string().contains("120 bytes"), "{over}");

    let fits = try_call(&app, &token, "tutor_state", with("q".repeat(100))).await;
    assert!(!refused(&fits), "{fits}");

    let full = try_call(&app, &token, "tutor_state", with("q".to_owned())).await;
    assert!(refused(&full), "{full}");

    let off = try_call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "T", "keep_answers": false }),
    )
    .await;
    assert!(!refused(&off), "{off}");
    let room = try_call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "T", "notes": "n".repeat(119) }),
    )
    .await;
    assert!(!refused(&room), "removed answers leave room: {room}");
}

#[laravel::test]
async fn answers_and_choices_stay_with_their_learner(_app: Application) -> laravel::Result<()> {
    let ada = User::factory().create().await?;
    let grace = User::factory().create().await?;
    let subskill_of = async |user: &User| {
        database_scope::within(Some(user), async || {
            let skill_map = SkillMap::first_or_create(
                SkillMap::user_id.eq(user.id) & SkillMap::topic.eq("Rust"),
                create!(SkillMap { .. }),
            )
            .await?;

            create!(Subskill {
                user_id: user.id,
                skill_map_id: skill_map.id,
                name: "moves",
                key: "moves"
            })
            .await
        })
        .await
    };
    let adas = subskill_of(&ada).await?;
    let graces = subskill_of(&grace).await?;
    let answering = async |as_user: &User, user_id: u64, on: &Subskill, skill_map_id: u64| {
        database_scope::within(Some(as_user), async || {
            create!(SubskillAnswer {
                user_id,
                skill_map_id,
                subskill_id: on.id,
                question: "q",
                answer: "a",
                result: app::models::AnswerResult::Right,
                created_at: laravel::now().timestamp()
            })
            .await
        })
        .await
    };

    answering(&ada, ada.id, &adas, adas.skill_map_id).await?;
    assert!(
        answering(&ada, ada.id, &graces, graces.skill_map_id).await.is_err(),
        "on another learner's subskill"
    );
    assert!(
        answering(&ada, ada.id, &adas, graces.skill_map_id).await.is_err(),
        "on a subskill of another topic"
    );
    assert!(
        answering(&ada, grace.id, &adas, adas.skill_map_id).await.is_err(),
        "for another learner"
    );

    let choosing = async |as_user: &User, user_id: u64| {
        database_scope::within(Some(as_user), async || {
            create!(LearnerChoice {
                user_id,
                keeps_answers: true
            })
            .await
        })
        .await
    };
    choosing(&ada, ada.id).await?;
    assert!(choosing(&ada, grace.id).await.is_err(), "for another learner");

    let seen = database_scope::within(Some(&grace), async || {
        Ok((SubskillAnswer::all().await?, LearnerChoice::all().await?))
    })
    .await?;
    assert!(seen.0.is_empty() && seen.1.is_empty());

    Ok(())
}

const NAMES: [&str; 3] = ["A", "B", "C"];
const RESULTS: [&str; 3] = ["right", "partly", "wrong"];

#[derive(Clone, Debug)]
enum Step {
    Choose(bool),
    /// Answers for one subskill, by index into `NAMES`: each a result by index into `RESULTS`.
    Answer(usize, Vec<usize>),
    Read,
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        1 => any::<bool>().prop_map(Step::Choose),
        6 => (0..NAMES.len(), prop::collection::vec(0..RESULTS.len(), 0..=20))
            .prop_map(|(subskill, results)| Step::Answer(subskill, results)),
        1 => Just(Step::Read),
    ]
}

/// What a learner should find kept: their choice, and of each subskill the latest answers.
#[derive(Default)]
struct Model {
    keeps: Option<bool>,
    kept: BTreeMap<usize, Vec<(String, usize)>>,
    asked: usize,
}

impl Model {
    fn counts(&self, subskills: &[usize]) -> [i64; 3] {
        [0, 1, 2].map(|result| {
            subskills
                .iter()
                .flat_map(|subskill| self.kept.get(subskill).into_iter().flatten())
                .filter(|(_, was)| *was == result)
                .count() as i64
        })
    }

    fn recent(&self, subskill: usize) -> Vec<&str> {
        let kept = self.kept.get(&subskill).map(Vec::as_slice).unwrap_or_default();

        kept[kept.len().saturating_sub(SHOWN)..]
            .iter()
            .map(|(question, _)| question.as_str())
            .collect()
    }
}

/// Whatever a learner chooses and answers, in any order, the map shows what the model keeps:
/// nothing before they choose to, the latest of each subskill, with "B" counted toward "A".
#[laravel::test]
async fn kept_answers_agree_with_the_model(app: Application) {
    for steps in samples(prop::collection::vec(step(), 1..12)) {
        app.travel(1.minutes());

        let (_, token) = learner().await;
        let mut model = Model::default();

        save(
            &app,
            &token,
            json!({ "subskills": [
                { "name": "A", "level": 0 },
                { "name": "B", "level": 1, "parent": "A" },
                { "name": "C", "level": 1 },
            ] }),
        )
        .await;

        for step in &steps {
            app.travel(1.minutes());

            let map = match step {
                Step::Choose(keep) => {
                    model.keeps = Some(*keep);
                    if !keep {
                        model.kept.clear();
                    }

                    save(&app, &token, json!({ "keep_answers": keep })).await
                }
                Step::Answer(subskill, results) => {
                    let sent: Vec<(String, usize)> = results
                        .iter()
                        .map(|result| {
                            model.asked += 1;
                            (format!("q{}", model.asked), *result)
                        })
                        .collect();
                    let answers: Vec<Value> = sent
                        .iter()
                        .map(|(question, result)| answer(question, RESULTS[*result]))
                        .collect();
                    let saved = save(
                        &app,
                        &token,
                        json!({ "subskills": [{ "name": NAMES[*subskill], "level": 1, "answers": answers }] }),
                    )
                    .await;

                    if model.keeps == Some(true) {
                        assert_eq!(saved["answers_saved"], sent.len(), "{steps:?} at {step:?}");

                        let kept = model.kept.entry(*subskill).or_default();
                        kept.extend(sent);
                        kept.drain(..kept.len().saturating_sub(KEPT));
                    } else {
                        assert_eq!(saved["answers_saved"], 0, "{steps:?} at {step:?}");
                    }

                    saved
                }
                Step::Read => read(&app, &token).await,
            };

            let expected = match model.keeps {
                None => "ask",
                Some(true) => "on",
                Some(false) => "off",
            };
            assert_eq!(map["keep_answers"], expected, "{steps:?} at {step:?}");

            for (index, name) in NAMES.iter().enumerate() {
                let shown = subskill(&map, name);
                let counted: &[usize] = if index == 0 { &[0, 1] } else { &[index] };

                assert_eq!(counts(shown), model.counts(counted), "{name} in {steps:?} at {step:?}");
                assert_eq!(questions(shown), model.recent(index), "{name} in {steps:?} at {step:?}");
            }
        }
    }
}

/// A page of an app built on the core changes the choice with the same action the tool uses.
#[laravel::test]
async fn the_choice_can_be_changed_outside_a_session(app: Application) {
    use app::actions::tutor::{self, AnswerKeeping};

    let (user, token) = learner().await;
    let (other, another) = learner().await;
    let moves = json!([{ "name": "Moves", "level": 2, "answers": [answer("What moves?", "wrong")] }]);
    save(&app, &another, json!({ "keep_answers": true, "subskills": moves })).await;

    let choose = async |user: &User, keep: bool| {
        database_scope::within(Some(user), async || tutor::choose_answer_keeping(user, keep).await)
            .await
            .unwrap()
    };

    assert_eq!(choose(&user, true).await, AnswerKeeping::On);
    assert_eq!(
        save(&app, &token, json!({ "subskills": moves })).await["answers_saved"],
        1
    );

    assert_eq!(choose(&user, false).await, AnswerKeeping::Off);
    let map = read(&app, &token).await;
    assert_eq!(map["keep_answers"], "off");
    assert_eq!(counts(subskill(&map, "Moves")), [0, 0, 0]);

    assert_eq!(
        counts(subskill(&read(&app, &another).await, "Moves")),
        [0, 0, 1],
        "{}",
        other.email
    );
}
