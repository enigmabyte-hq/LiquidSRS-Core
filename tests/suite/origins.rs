//! Each card and subskill keeps what made it: the Core version and commit that saved it, and the
//! model and client an assistant reported, so a later review can tell what to look at again.

#[path = "../../build/commit.rs"]
mod commit;

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use app::actions::archives::{self, Archive};
use app::actions::cards::{self, CardEdit, NewCard};
use app::actions::decks;
use app::models::{Card, CardSource, Origin, Subskill, User};
use app::support::database_scope;
use app::support::names::Name;
use laravel::model::create;
use laravel::testing::prelude::*;
use proptest::prelude::*;
use serde_json::Value;

use crate::common::{call, learner, refused, samples, try_call};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const COMMIT: &str = env!("LIQUIDSRS_COMMIT");

async fn origin_of(card_id: u64) -> Option<Origin> {
    let card = Card::find(card_id).await.unwrap().unwrap();

    match card.origin_id {
        Some(id) => Origin::find(id).await.unwrap(),
        None => None,
    }
}

async fn origins_of(user: &User) -> Vec<Origin> {
    Origin::query()
        .filter(Origin::user_id.eq(user.id))
        .order_by(Origin::id)
        .get()
        .await
        .unwrap()
}

fn card_ids(created: &Value) -> Vec<u64> {
    created["card_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_u64().unwrap())
        .collect()
}

async fn create_cards(app: &Application, token: &str, front: &str, model: Option<&str>) -> Value {
    let mut arguments = json!({ "deck": "Spanish", "cards": [{ "front": front, "back": "answer" }] });
    if let Some(model) = model {
        arguments["model"] = json!(model);
    }

    try_call(app, token, "create_cards", arguments).await
}

#[laravel::test]
async fn cards_made_through_mcp_carry_this_build_and_the_reported_model(app: Application) {
    let (_, token) = learner().await;

    let created = call(
        &app,
        &token,
        "create_cards",
        json!({
            "deck": "Spanish",
            "cards": [{ "front": "hola", "back": "hello" }, { "front": "adiós", "back": "goodbye" }],
            "model": "  Claude-Sonnet-4-5 ",
        }),
    )
    .await;

    for id in card_ids(&created) {
        let origin = origin_of(id).await.unwrap();

        assert_eq!(origin.core_version, VERSION);
        assert_eq!(origin.core_commit, COMMIT);
        assert_eq!(origin.model, "claude-sonnet-4-5");
        assert_eq!(origin.client, "", "a token the learner made names no client");
    }
}

#[laravel::test]
async fn a_learner_keeps_one_row_per_stamp(app: Application) {
    let (ada, token) = learner().await;
    let (grace, other) = learner().await;

    for (token, front, model) in [
        (&token, "uno", Some("model-1")),
        (&token, "dos", Some("MODEL-1")),
        (&token, "tres", Some("model-2")),
        (&token, "cuatro", None),
        (&other, "uno", Some("model-1")),
    ] {
        assert!(!refused(&create_cards(&app, token, front, model).await));
    }

    let models = |origins: Vec<Origin>| origins.into_iter().map(|origin| origin.model).collect::<Vec<_>>();
    assert_eq!(models(origins_of(&ada).await), ["model-1", "model-2", ""]);
    assert_eq!(models(origins_of(&grace).await), ["model-1"]);

    let seen = database_scope::within(Some(&grace), async || Origin::all().await)
        .await
        .unwrap();
    assert_eq!(seen.len(), 1, "a learner sees only their own origins");
}

#[laravel::test]
async fn a_card_cant_point_at_another_learners_origin(_app: Application) {
    let ada = User::factory().create().await.unwrap();
    let grace = User::factory().create().await.unwrap();
    let deck = decks::find_or_create(&ada, &Name::new("Spanish").unwrap())
        .await
        .unwrap();
    let notes = cards::checked(vec![NewCard {
        front: "hola".to_owned(),
        ..NewCard::default()
    }])
    .unwrap();
    let grace_deck = decks::find_or_create(&grace, &Name::new("Spanish").unwrap())
        .await
        .unwrap();
    cards::create(&grace_deck, notes.clone(), CardSource::Web)
        .await
        .unwrap();
    let theirs = origins_of(&grace).await[0].id;

    let made = create!(Card {
        deck_id: deck.id,
        user_id: ada.id,
        front: "hola",
        back: "hello",
        origin_id: Some(theirs),
    })
    .await;

    assert!(made.is_err());
}

/// Any text is taken as a model when, trimmed, it is printable ASCII of up to 100 characters with a
/// version number in it, and kept in lower case. Anything else is refused before a card is saved.
#[laravel::test]
async fn a_model_is_taken_only_when_it_can_be_stored(app: Application) {
    let (user, token) = learner().await;
    let models = prop_oneof![
        "[ -~]{0,110}",
        "\\PC{0,20}",
        "[a-z0-9.-]{1,20}[\\x00-\\x1f\\x7f][a-z]{0,5}",
        "(claude-)?(haiku|sonnet|opus)(-[0-9]{1,2}){0,2}",
    ];

    for (case, model) in samples(models).enumerate() {
        let front = format!("card {case}");
        let result = create_cards(&app, &token, &front, Some(&model)).await;
        let trimmed = model.trim();
        let fits = trimmed.chars().count() <= 100
            && trimmed.chars().all(|char| char.is_ascii_graphic() || char == ' ')
            && (trimmed.is_empty() || trimmed.chars().any(|char| char.is_ascii_digit()));

        assert_eq!(!refused(&result), fits, "{model:?}: {result}");

        let saved = Card::query()
            .filter(Card::user_id.eq(user.id) & Card::front.eq(front.as_str()))
            .first()
            .await
            .unwrap();
        match saved {
            Some(card) => {
                assert!(fits, "{model:?}");
                assert_eq!(origin_of(card.id).await.unwrap().model, trimmed.to_ascii_lowercase());
            }
            None => assert!(!fits, "{model:?}"),
        }
    }
}

#[laravel::test]
async fn a_tutor_save_stamps_the_subskills_and_cards_it_adds(app: Application) {
    let (user, token) = learner().await;

    let saved = call(
        &app,
        &token,
        "tutor_state",
        json!({
            "topic": "Rust",
            "model": "model-1",
            "subskills": [{ "name": "Ownership", "level": 1 }],
            "cards": [{ "front": "Who frees a value?", "back": "Its owner", "subskill": "Ownership", "level": 1 }],
        }),
    )
    .await;
    call(
        &app,
        &token,
        "tutor_state",
        json!({
            "topic": "Rust",
            "model": "model-2",
            "subskills": [{ "name": "Ownership", "level": 2 }, { "name": "Borrowing", "level": 0, "new": true }],
        }),
    )
    .await;

    let model_of_subskill = async |name: &str| {
        let subskill = Subskill::query()
            .filter(Subskill::user_id.eq(user.id) & Subskill::name.eq(name))
            .first()
            .await
            .unwrap()
            .unwrap();
        Origin::find(subskill.origin_id.unwrap()).await.unwrap().unwrap().model
    };
    assert_eq!(
        model_of_subskill("Ownership").await,
        "model-1",
        "a subskill keeps what added it"
    );
    assert_eq!(model_of_subskill("Borrowing").await, "model-2");

    let card = Card::query()
        .filter(Card::user_id.eq(user.id))
        .first()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(origin_of(card.id).await.unwrap().model, "model-1", "{saved}");
}

#[laravel::test]
async fn pages_stamp_this_build_without_a_model_and_an_edit_moves_the_stamp(app: Application) {
    let (user, token) = learner().await;
    let created = call(
        &app,
        &token,
        "create_cards",
        json!({
            "deck": "Spanish",
            "cards": [{ "front": "hola", "back": "hello" }],
            "model": "model-1",
        }),
    )
    .await;
    let id = card_ids(&created)[0];

    let edit = CardEdit {
        front: "hola".to_owned(),
        back: "hi".to_owned(),
        html: None,
    };
    cards::update(&user, id, &edit).await.unwrap().unwrap();

    let origin = origin_of(id).await.unwrap();
    assert_eq!((origin.core_version.as_str(), origin.model.as_str()), (VERSION, ""));
}

#[cfg(feature = "oauth")]
#[laravel::test]
async fn an_assistant_that_signed_in_is_stamped_with_its_client(app: Application) {
    use app::models::{ApiToken, OAuthClient};
    use laravel::db::Json;

    let user = User::factory().create().await.unwrap();
    let client = create!(OAuthClient {
        id: laravel::str::Uuid::new_v4(),
        name: "Claude",
        redirect_uris: Json(vec!["https://claude.ai/callback".to_owned()]),
    })
    .await
    .unwrap();
    let plain_text = format!("{}{}", ApiToken::PREFIX, laravel::str::random(48));
    create!(ApiToken {
        user_id: user.id,
        name: "Claude",
        token_hash: ApiToken::hash(&plain_text),
        oauth_client_id: Some(client.id),
    })
    .await
    .unwrap();

    let created = call(
        &app,
        &plain_text,
        "create_cards",
        json!({
            "deck": "Spanish",
            "cards": [{ "front": "hola", "back": "hello" }],
            "model": "claude-opus-4-5",
        }),
    )
    .await;

    let origin = origin_of(card_ids(&created)[0]).await.unwrap();
    assert_eq!(
        (origin.client.as_str(), origin.model.as_str()),
        ("Claude", "claude-opus-4-5")
    );
}

#[laravel::test]
async fn an_archive_carries_each_cards_stamp(app: Application) {
    let (from, token) = learner().await;
    let to = User::factory().create().await.unwrap();
    for (front, model) in [("uno", "model-1"), ("dos", "model-2")] {
        assert!(!refused(&create_cards(&app, &token, front, Some(model)).await));
    }

    let exported = archives::export(&from).await.unwrap();
    let json = serde_json::to_value(&exported).unwrap();
    archives::import(&to, &exported).await.unwrap();

    assert_eq!(
        serde_json::to_value(archives::export(&to).await.unwrap()).unwrap(),
        json
    );
    let stamps = |origins: Vec<Origin>| {
        origins
            .into_iter()
            .map(|origin| (origin.core_version, origin.core_commit, origin.model, origin.client))
            .collect::<Vec<_>>()
    };
    assert_eq!(stamps(origins_of(&to).await), stamps(origins_of(&from).await));
}

#[laravel::test]
async fn an_archive_without_stamps_imports_cards_with_none(_app: Application) {
    let to = User::factory().create().await.unwrap();
    let archive: Archive = serde_json::from_value(json!({
        "liquidsrs_archive": 1,
        "decks": [{
            "uid": "4e0c8b9e-62c6-4f6b-9a50-6c1c64b7d1a1",
            "name": "Old",
            "cards": [{ "uid": "8a6c9a4e-0d0a-4b8f-8f7d-2f2b3c1d9e10", "kind": "basic", "front": "hola" }],
        }],
    }))
    .unwrap();

    archives::import(&to, &archive).await.unwrap();

    let card = Card::query()
        .filter(Card::user_id.eq(to.id))
        .first()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(card.origin_id, None);
    assert!(origins_of(&to).await.is_empty());
}

#[laravel::test]
async fn an_archive_with_a_stamp_that_cant_be_stored_is_refused(_app: Application) {
    let to = User::factory().create().await.unwrap();

    for origin in [
        json!({ "core_version": "" }),
        json!({ "core_version": "0.3.0", "core_commit": "main" }),
        json!({ "core_version": "0.3.0", "core_commit": "0a1b2c3" }),
        json!({ "core_version": "0.3.0", "core_commit": "0a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9" }),
        json!({ "core_version": "0.3.0", "core_commit": "0a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0" }),
        json!({ "core_version": "0.3.0", "core_commit": "0A1B2C3D4E5F6A7B8C9D0E1F2A3B4C5D6E7F8A9B" }),
        json!({ "core_version": "0.3.0", "core_commit": "g".repeat(40) }),
        json!({ "core_version": "0.3.0", "model": "m".repeat(101) }),
        json!({ "core_version": "0.3.0", "client": "c".repeat(121) }),
        json!({ "core_version": "0.3.0\u{0}" }),
    ] {
        let archive: Archive = serde_json::from_value(json!({
            "liquidsrs_archive": 1,
            "decks": [{
                "uid": "4e0c8b9e-62c6-4f6b-9a50-6c1c64b7d1a1",
                "name": "Old",
                "cards": [{
                    "uid": "8a6c9a4e-0d0a-4b8f-8f7d-2f2b3c1d9e10",
                    "kind": "basic",
                    "front": "hola",
                    "origin": origin,
                }],
            }],
        }))
        .unwrap();

        assert!(
            archives::check(&archive, laravel::now().timestamp()).is_err(),
            "{origin}"
        );
        assert!(archives::import(&to, &archive).await.is_err(), "{origin}");
    }
}

#[laravel::test]
async fn an_archive_stamped_with_a_full_commit_imports_it(_app: Application) {
    let to = User::factory().create().await.unwrap();
    let commit = "0a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b";
    let archive: Archive = serde_json::from_value(json!({
        "liquidsrs_archive": 1,
        "decks": [{
            "uid": "4e0c8b9e-62c6-4f6b-9a50-6c1c64b7d1a1",
            "name": "Old",
            "cards": [{
                "uid": "8a6c9a4e-0d0a-4b8f-8f7d-2f2b3c1d9e10",
                "kind": "basic",
                "front": "hola",
                "origin": { "core_version": "0.3.0", "core_commit": commit },
            }],
        }],
    }))
    .unwrap();

    archives::import(&to, &archive).await.unwrap();

    let origins = origins_of(&to).await;
    assert_eq!(origins.len(), 1);
    assert_eq!(origins[0].core_commit, commit);
}

#[derive(Clone, Debug)]
enum Step {
    Create { model: Option<u8> },
    EditOnPage { card: usize },
    EditByImport { card: usize, model: Option<u8> },
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let model = prop::option::of(0u8..3);
    let step = prop_oneof![
        model.clone().prop_map(|model| Step::Create { model }),
        (0usize..8).prop_map(|card| Step::EditOnPage { card }),
        ((0usize..8), model).prop_map(|(card, model)| Step::EditByImport { card, model }),
    ];

    prop::collection::vec(step, 1..12)
}

fn model_name(model: Option<u8>) -> String {
    model.map(|model| format!("model-{model}")).unwrap_or_default()
}

/// Cards are made by assistants with random models, then edited on a page or replaced by a later
/// version from an archive. Each card's stamp always names what wrote its current sides.
#[laravel::test]
async fn a_cards_stamp_follows_whatever_wrote_its_sides(app: Application) {
    for steps in samples(steps()) {
        let (user, token) = learner().await;
        let mut written_by: Vec<(u64, String)> = Vec::new();

        for (index, step) in steps.iter().enumerate() {
            app.travel(1.minute());

            match *step {
                Step::Create { model } => {
                    let name = model_name(model);
                    let result =
                        create_cards(&app, &token, &format!("card {index}"), model.map(|_| name.as_str())).await;
                    written_by.push((card_ids(&result["structuredContent"])[0], name));
                }
                Step::EditOnPage { card } => {
                    let Some((id, writer)) = written_by.get_mut(card) else {
                        continue;
                    };
                    let edit = CardEdit {
                        front: format!("edited {index}"),
                        back: String::new(),
                        html: None,
                    };
                    cards::update(&user, *id, &edit).await.unwrap().unwrap();
                    *writer = String::new();
                }
                Step::EditByImport { card, model } => {
                    let Some((id, writer)) = written_by.get_mut(card) else {
                        continue;
                    };
                    let mut archive = serde_json::to_value(archives::export(&user).await.unwrap()).unwrap();
                    let uid = Card::find(*id).await.unwrap().unwrap().uid.to_string();
                    for deck in archive["decks"].as_array_mut().unwrap() {
                        for archived in deck["cards"].as_array_mut().unwrap() {
                            if archived["uid"] == uid.as_str() {
                                archived["front"] = json!(format!("imported {index}"));
                                archived["updated_at"] = json!(laravel::now().to_string());
                                archived["origin"] = json!({ "core_version": "0.1.0", "model": model_name(model) });
                            }
                        }
                    }
                    app.travel(1.minute());
                    let archive: Archive = serde_json::from_value(archive).unwrap();
                    archives::import(&user, &archive).await.unwrap();
                    *writer = model_name(model);
                }
            }
        }

        let expected: HashMap<u64, String> = written_by.into_iter().collect();
        for (id, model) in &expected {
            assert_eq!(&origin_of(*id).await.unwrap().model, model, "{steps:?}");
        }
    }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("liquidsrs-commit-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

const SHA: &str = "91bf5bed62db1627a753175c8f28cc0fd9c5f2ca";

#[test]
fn the_commit_is_read_from_a_branch_head() {
    let dir = scratch("loose");
    write(&dir.join(".git/HEAD"), "ref: refs/heads/master\n");
    write(&dir.join(".git/refs/heads/master"), &format!("{SHA}\n"));

    assert_eq!(commit::commit_in(&dir).0, SHA);
}

#[test]
fn the_commit_is_read_from_packed_refs() {
    let dir = scratch("packed");
    write(&dir.join(".git/HEAD"), "ref: refs/heads/main\n");
    write(
        &dir.join(".git/packed-refs"),
        &format!(
            "# pack-refs with: peeled fully-peeled sorted\n{} refs/heads/other\n{SHA} refs/heads/main\n",
            "a".repeat(40)
        ),
    );

    assert_eq!(commit::commit_in(&dir).0, SHA);
}

#[test]
fn the_commit_is_read_from_a_detached_head_a_worktree_and_a_package() {
    let detached = scratch("detached");
    write(&detached.join(".git/HEAD"), &SHA.to_uppercase());
    assert_eq!(commit::commit_in(&detached).0, SHA);

    let worktree = scratch("worktree");
    write(&worktree.join(".git"), "gitdir: elsewhere/.git\n");
    write(&worktree.join("elsewhere/.git/HEAD"), SHA);
    assert_eq!(commit::commit_in(&worktree).0, SHA);

    let package = scratch("package");
    write(
        &package.join(".cargo_vcs_info.json"),
        &format!("{{\n  \"git\": {{\n    \"sha1\": \"{SHA}\"\n  }},\n  \"path_in_vcs\": \"\"\n}}"),
    );
    assert_eq!(commit::commit_in(&package).0, SHA);
}

#[test]
fn no_commit_is_made_up() {
    let none = scratch("none");
    assert_eq!(commit::commit_in(&none).0, "");

    let broken = scratch("broken");
    write(&broken.join(".git/HEAD"), "ref: refs/heads/gone\n");
    assert_eq!(commit::commit_in(&broken).0, "");

    let short = scratch("short");
    write(&short.join(".git/HEAD"), "91bf5be");
    assert_eq!(commit::commit_in(&short).0, "");

    proptest!(|(text in "\\PC{0,60}")| {
        let found = commit::sha(&text);
        prop_assert_eq!(found.is_some(), text.trim().len() == 40 && text.trim().bytes().all(|byte| byte.is_ascii_hexdigit()));
    });
}

#[test]
fn this_build_knows_its_commit() {
    assert!(COMMIT.is_empty() || commit::sha(COMMIT).as_deref() == Some(COMMIT));
    assert_eq!(commit::commit_in(Path::new(env!("CARGO_MANIFEST_DIR"))).0, COMMIT);
}
