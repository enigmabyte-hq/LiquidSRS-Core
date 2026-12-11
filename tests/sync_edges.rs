//! Syncing at its edges: which side's deck or card wins, when nothing should change, and the sync
//! commands.

mod common;

use app::actions::archives::{self, Archive, Imported};
use app::actions::cards::{self, NewCard};
use app::actions::{Limit, Refusal, decks, sync};
use app::models::{Card, CardKind, CardSource, Deck, User};
use app::support::names::Name;
use laravel::db;
use laravel::http::client;
use laravel::testing::prelude::*;
use serde_json::Value;

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

async fn exported(user: &User) -> Value {
    serde_json::to_value(archives::export(user).await.unwrap()).unwrap()
}

fn archive(value: Value) -> Archive {
    serde_json::from_value(value).unwrap()
}

async fn deck_named(user: &User, text: &str) -> Option<Deck> {
    Deck::first_where(Deck::user_id.eq(user.id) & Deck::name.eq(text))
        .await
        .unwrap()
}

async fn one_card(user: &User, kind: CardKind, html: Option<&str>) -> Card {
    let deck = decks::find_or_create(user, &name("Spanish")).await.unwrap();
    let note = NewCard {
        kind,
        front: "hola".to_owned(),
        back: "hello".to_owned(),
        html: html.map(str::to_owned),
    };
    cards::create(&deck, cards::checked(vec![note]).unwrap(), CardSource::Web)
        .await
        .unwrap()
        .remove(0)
}

fn later() -> Value {
    json!(laravel::now().timestamp())
}

/// A deck takes a later description, keeps its own against an older one, and an archive's blank
/// description is none.
#[laravel::test]
async fn decks_take_the_later_description(app: Application) {
    let user = User::factory().create().await.unwrap();
    let mine = decks::find_or_create(&user, &name("Spanish")).await.unwrap();
    decks::update(&user, mine.id, &name("Spanish"), Some("mine"))
        .await
        .unwrap();

    let older = archive(json!({ "liquidsrs_archive": 1, "decks": [
        { "uid": laravel::str::uuid(), "name": "Spanish", "description": "theirs", "updated_at": "2020-01-01T00:00:00Z" },
        { "uid": laravel::str::uuid(), "name": "French", "description": "  Words  " },
        { "uid": laravel::str::uuid(), "name": "German", "description": "   " },
    ] }));
    archives::import(&user, &older).await.unwrap();
    assert_eq!(
        deck_named(&user, "Spanish").await.unwrap().description.as_deref(),
        Some("mine")
    );
    assert_eq!(
        deck_named(&user, "French").await.unwrap().description.as_deref(),
        Some("Words")
    );
    assert_eq!(deck_named(&user, "German").await.unwrap().description, None);

    app.travel(1.minute());
    let mut newer = exported(&user).await;
    for deck in newer["decks"].as_array_mut().unwrap() {
        if deck["name"] == "Spanish" {
            deck["description"] = json!("theirs");
            deck["updated_at"] = later();
        }
    }
    let imported = archives::import(&user, &archive(newer)).await.unwrap();
    assert_eq!(imported.updated, 1);
    assert_eq!(
        deck_named(&user, "Spanish").await.unwrap().description.as_deref(),
        Some("theirs")
    );
}

/// A deck renamed elsewhere frees its old name for a deck the archive makes under it.
#[laravel::test]
async fn a_renamed_deck_frees_its_old_name(app: Application) {
    let user = User::factory().create().await.unwrap();
    let deck = decks::find_or_create(&user, &name("Spanish")).await.unwrap();

    app.travel(1.minute());
    let renamed = archive(json!({ "liquidsrs_archive": 1, "decks": [
        { "uid": deck.uid, "name": "Español", "updated_at": later() },
        { "uid": laravel::str::uuid(), "name": "Spanish" },
    ] }));
    archives::import(&user, &renamed).await.unwrap();

    assert!(deck_named(&user, "Español").await.is_some());
    assert!(
        deck_named(&user, "Spanish")
            .await
            .is_some_and(|other| other.id != deck.id)
    );
}

/// A change dated the same moment as this server's last one changes nothing.
#[laravel::test]
async fn a_change_at_the_same_moment_changes_nothing(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    one_card(&user, CardKind::Basic, None).await;

    let mut same = exported(&user).await;
    same["decks"][0]["description"] = json!("theirs");
    same["decks"][0]["cards"][0]["front"] = json!("buenas");

    assert_eq!(
        archives::import(&user, &archive(same)).await.unwrap(),
        Imported::default()
    );
}

/// Cards take later sides and HTML, but never another kind, and an unchanged custom card stays.
#[laravel::test]
async fn cards_take_later_sides_of_the_same_kind(app: Application) {
    let user = User::factory().create().await.unwrap();
    let custom = one_card(&user, CardKind::Custom, Some("<p>one</p>")).await;
    let basic = one_card(&user, CardKind::Basic, None).await;

    app.travel(1.minute());
    let mut unchanged = exported(&user).await;
    for card in unchanged["decks"][0]["cards"].as_array_mut().unwrap() {
        card["updated_at"] = later();
    }
    assert_eq!(
        archives::import(&user, &archive(unchanged)).await.unwrap(),
        Imported::default()
    );

    app.travel(1.minute());
    let mut changed = exported(&user).await;
    for card in changed["decks"][0]["cards"].as_array_mut().unwrap() {
        card["updated_at"] = later();
        if card["uid"] == json!(custom.uid) {
            card["html"] = json!("<p>two</p>");
        } else {
            card["kind"] = json!("reverse");
            card["front"] = json!("perro");
        }
    }
    let imported = archives::import(&user, &archive(changed)).await.unwrap();

    assert_eq!(imported.updated, 1);
    assert_eq!(
        Card::find(custom.id).await.unwrap().unwrap().html.as_deref(),
        Some("<p>two</p>")
    );
    assert_eq!(Card::find(basic.id).await.unwrap().unwrap().front, "hola");
}

fn app_with_two_cards_and_few_bytes() -> Application {
    app::testing::configure()
        .with_envs([("MOST_CARDS_PER_LEARNER", "2"), ("MOST_CARD_BYTES_PER_LEARNER", "40")])
        .create()
}

/// Cards a learner already has don't count against their limits; a later card that grows past
/// the byte limit is refused, and one that doesn't grow is taken even past both limits.
#[laravel::test(app = app_with_two_cards_and_few_bytes)]
async fn later_cards_fit_the_learners_limits(app: Application) {
    let user = User::factory().create().await.unwrap();
    let first = one_card(&user, CardKind::Basic, None).await;
    one_card(&user, CardKind::Basic, None).await;

    let again = exported(&user).await;
    assert_eq!(
        archives::import(&user, &archive(again)).await.unwrap(),
        Imported::default()
    );

    app.travel(1.minute());
    let mut grown = exported(&user).await;
    grown["decks"][0]["cards"][0]["back"] = json!("x".repeat(40));
    grown["decks"][0]["cards"][0]["updated_at"] = later();
    let error = archives::import(&user, &archive(grown)).await.unwrap_err();
    assert_eq!(Refusal::of(&error).and_then(Refusal::limit), Some(Limit::CardBytes));

    // Past both limits, as after they were lowered: three cards, and more bytes than allowed.
    let id = first.id;
    db::query!("UPDATE cards SET back = repeat('y', 40) WHERE id = {id}")
        .statement()
        .await
        .unwrap();
    db::query!(
        "INSERT INTO cards (deck_id, user_id, kind, front, back, source, created_at, updated_at)
         SELECT deck_id, user_id, kind, 'extra', back, source, created_at, updated_at FROM cards WHERE id = {id}"
    )
    .statement()
    .await
    .unwrap();
    app.travel(1.minute());
    let mut same_size = exported(&user).await;
    for card in same_size["decks"][0]["cards"].as_array_mut().unwrap() {
        if card["uid"] == json!(first.uid) {
            card["back"] = json!("z".repeat(40));
            card["updated_at"] = later();
        }
    }
    assert_eq!(archives::import(&user, &archive(same_size)).await.unwrap().updated, 1);
}

/// Linking takes HTTPS, or HTTP to this machine by any of its names, and only a server that says
/// where its archive is.
#[laravel::test]
async fn linking_takes_only_servers_that_can_sync(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let version = json!({ "api": "v1", "archive": "/api/v1/archive" });
    let _http = client::fake()
        .with("localhost:8000/api/v1/version", version.clone())
        .with("[::1]:8000/api/v1/version", version.clone())
        .with("old.example/api/v1/version", json!({ "api": "v1" }))
        .with("*", version);

    for url in ["http://localhost:8000", "http://[::1]:8000", "https://sync.example"] {
        assert!(sync::link(&user, url, "token").await.is_ok(), "{url}");
    }
    for url in ["ftp://localhost", "http://sync.example", "https://old.example"] {
        assert!(sync::link(&user, url, "token").await.is_err(), "{url}");
    }
    assert!(sync::link(&user, "https://sync.example", "  ").await.is_err());
}

#[laravel::test]
async fn the_sync_command_says_how_it_went(app: Application) {
    let user = User::factory().create().await.unwrap();
    let email = user.email.as_str();

    app.command_args(["sync", "nobody@example.com"])
        .await
        .assert_exit_code(1);
    app.command_args(["sync", email])
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("isn't linked");

    let _http = client::fake()
        .with(
            "sync.example/api/v1/version",
            json!({ "api": "v1", "archive": "/api/v1/archive" }),
        )
        .with(
            "sync.example/api/v1/archive",
            client::sequence()
                .push(json!({ "liquidsrs_archive": 1, "decks": [] }))
                .push(json!({ "decks": 0, "cards": 0, "reviews": 0, "updated": 0, "deleted": 0 }))
                .push(401),
        );
    sync::link(&user, "https://sync.example", "token").await.unwrap();

    app.command_args(["sync", email])
        .await
        .assert_successful()
        .assert_output_contains("Here: 0 decks");
    app.command_args(["sync", email])
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("didn't accept the token");
}

/// What the other server says when it refuses is shown without control characters, and only
/// its start.
#[laravel::test]
async fn a_refusal_from_the_other_server_is_shown_as_plain_text(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let _http = client::fake()
        .with(
            "sync.example/api/v1/version",
            json!({ "api": "v1", "archive": "/api/v1/archive" }),
        )
        .with(
            "sync.example/api/v1/archive",
            client::response()
                .status(422)
                .json(json!({ "message": format!("No\u{1b}[2J room\u{7}\n{}", "x".repeat(600)) })),
        );
    sync::link(&user, "https://sync.example", "token").await.unwrap();

    let error = sync::run(&user).await.unwrap_err();
    let message = Refusal::of(&error).unwrap().message().to_owned();

    assert!(
        message.starts_with("https://sync.example refused the sync: No[2J room"),
        "{message}"
    );
    assert!(!message.chars().any(char::is_control));
    assert_eq!(
        message.rsplit("room").next().map(str::len),
        Some(500 - "No[2J room".len())
    );
}
