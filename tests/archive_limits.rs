//! Each check and limit on an archive, at its edge: the most it takes, and one more.

use app::actions::archives::{self, Archive, MOST_REVIEWS_PER_CARD};
use app::actions::cards::{LONGEST_HTML, LONGEST_TEXT};
use app::actions::decks::{LONGEST_DESCRIPTION, MOST_DECKS};
use app::actions::{Limit, Refusal};
use app::models::User;
use laravel::db;
use laravel::testing::prelude::*;
use laravel::time::{SignedDuration, Timestamp};
use serde_json::Value;

fn archive(decks: Vec<Value>) -> Archive {
    serde_json::from_value(json!({ "liquidsrs_archive": 1, "decks": decks })).unwrap()
}

fn deck(cards: Vec<Value>) -> Value {
    json!({ "uid": laravel::str::uuid(), "name": format!("Deck {}", laravel::str::uuid()), "cards": cards })
}

fn card(fields: Value) -> Value {
    let mut card = json!({ "uid": laravel::str::uuid(), "kind": "basic", "front": "Q", "back": "A" });
    card.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    card
}

fn reviews(count: usize, at: Timestamp) -> Value {
    (0..count)
        .map(|_| json!({ "uid": laravel::str::uuid(), "grade": "good", "reviewed_at": at }))
        .collect()
}

#[laravel::test]
async fn an_archive_may_go_up_to_each_limit_and_no_further(app: Application) {
    let _ = &app;
    let now = laravel::now().timestamp();
    let earlier: Timestamp = "2020-01-01T00:00:00Z".parse().unwrap();
    let decks = |count: u64| (0..count).map(|_| deck(vec![])).collect::<Vec<_>>();
    let described =
        |length: usize| vec![json!({ "uid": laravel::str::uuid(), "name": "Deck", "description": "d".repeat(length) })];
    let one = |fields: Value| vec![deck(vec![card(fields)])];
    let x = |length: usize| "x".repeat(length);

    let edges = [
        ("decks", decks(MOST_DECKS), decks(MOST_DECKS + 1)),
        (
            "description",
            described(LONGEST_DESCRIPTION),
            described(LONGEST_DESCRIPTION + 1),
        ),
        (
            "front",
            one(json!({ "front": x(LONGEST_TEXT) })),
            one(json!({ "front": x(LONGEST_TEXT + 1) })),
        ),
        (
            "back",
            one(json!({ "back": x(LONGEST_TEXT) })),
            one(json!({ "back": x(LONGEST_TEXT + 1) })),
        ),
        (
            "reviews",
            one(json!({ "reviews": reviews(MOST_REVIEWS_PER_CARD, earlier) })),
            one(json!({ "reviews": reviews(MOST_REVIEWS_PER_CARD + 1, earlier) })),
        ),
        (
            "review time",
            // Another server's clock may be up to an hour ahead.
            one(json!({ "reviews": reviews(1, now.checked_add(SignedDuration::from_hours(1)).unwrap()) })),
            one(json!({ "reviews": reviews(1, now.checked_add(SignedDuration::from_secs(3_601)).unwrap()) })),
        ),
        (
            "html",
            one(json!({ "kind": "custom", "html": x(LONGEST_HTML) })),
            one(json!({ "kind": "custom", "html": x(LONGEST_HTML + 1) })),
        ),
    ];

    let dated = |at: Timestamp| vec![json!({ "uid": laravel::str::uuid(), "name": "Deck", "updated_at": at })];
    let hour = SignedDuration::from_hours(1);
    let edges = edges.into_iter().chain([(
        "deck change time",
        dated(now.checked_add(hour).unwrap()),
        dated(now.checked_add(hour + SignedDuration::from_secs(1)).unwrap()),
    )]);

    for (what, most, more) in edges {
        assert_eq!(archives::check(&archive(most), now), Ok(()), "{what}");
        assert!(archives::check(&archive(more), now).is_err(), "{what}");
    }
}

/// Decks an archive shares with the learner, by uid or by name, don't count against the deck
/// limit; a new one does.
#[laravel::test]
async fn only_new_decks_count_against_the_deck_limit(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let id = user.id;
    let room = MOST_DECKS - 2;
    db::query!(
        "INSERT INTO decks (user_id, name, created_at, updated_at)
         SELECT {id}, 'Deck ' || n, now(), now() FROM generate_series(1, {room}) n"
    )
    .statement()
    .await
    .unwrap();
    let by_uid = app::actions::decks::find_or_create(&user, &app::support::names::Name::new("Kept").unwrap())
        .await
        .unwrap();
    app::actions::decks::find_or_create(&user, &app::support::names::Name::new("Named").unwrap())
        .await
        .unwrap();

    let shared = archive(vec![
        json!({ "uid": by_uid.uid, "name": "Kept", "cards": [card(json!({}))] }),
        json!({ "uid": laravel::str::uuid(), "name": "Named", "cards": [card(json!({}))] }),
    ]);
    let imported = archives::import(&user, &shared).await.unwrap();
    assert_eq!((imported.decks, imported.cards), (0, 2));

    let error = archives::import(&user, &archive(vec![deck(vec![])])).await.unwrap_err();
    assert_eq!(Refusal::of(&error).and_then(Refusal::limit), Some(Limit::Decks));
}

fn app_with_few_bytes() -> Application {
    app::testing::configure()
        .with_envs([("MOST_CARD_BYTES_PER_LEARNER", "100")])
        .create()
}

/// A custom card's HTML counts toward the bytes a learner's cards may hold.
#[laravel::test(app = app_with_few_bytes)]
async fn custom_html_counts_toward_the_byte_limit(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();

    let big = archive(vec![deck(vec![card(
        json!({ "kind": "custom", "html": "h".repeat(200) }),
    )])]);
    let error = archives::import(&user, &big).await.unwrap_err();
    assert_eq!(Refusal::of(&error).and_then(Refusal::limit), Some(Limit::CardBytes));

    let small = archive(vec![deck(vec![card(
        json!({ "kind": "custom", "html": "h".repeat(90) }),
    )])]);
    assert_eq!(archives::import(&user, &small).await.unwrap().cards, 1);
}

#[laravel::test]
async fn the_archive_commands_say_how_they_went(app: Application) {
    let user = User::factory().create().await.unwrap();
    let dir = std::env::temp_dir().join(format!("archive-commands-{}", laravel::str::uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
    let email = user.email.as_str();

    app.command_args(["archive:export", "nobody@example.com"])
        .await
        .assert_exit_code(1);
    app.command_args(["archive:import", "nobody@example.com", &path("none.json")])
        .await
        .assert_exit_code(1);

    let good = serde_json::to_string(&archive(vec![deck(vec![card(json!({}))])])).unwrap();
    std::fs::write(path("good.json"), &good).unwrap();
    std::fs::write(path("bad.json"), "{ not json").unwrap();
    std::fs::write(path("refused.json"), r#"{ "liquidsrs_archive": 2, "decks": [] }"#).unwrap();

    app.command_args(["archive:import", email, &path("good.json")])
        .await
        .assert_successful()
        .assert_error_output_contains("Imported 1 decks, 1 cards");
    for name in ["missing.json", "bad.json", "refused.json"] {
        app.command_args(["archive:import", email, &path(name)])
            .await
            .assert_exit_code(1);
    }

    app.command_args(["archive:export", email, &path("out.json")])
        .await
        .assert_successful();
    let written: Archive = serde_json::from_str(&std::fs::read_to_string(path("out.json")).unwrap()).unwrap();
    assert_eq!(written.decks.len(), 1);

    let printed = app.command_args(["archive:export", email]).await;
    printed.assert_successful();
    assert!(printed.output().contains("liquidsrs_archive"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[laravel::test]
async fn an_archive_lists_up_to_the_most_deletes(app: Application) {
    let _ = &app;
    let now = laravel::now().timestamp();
    let deleted = |count: usize| {
        let uids: Vec<String> = (0..count).map(|_| format!("\"{}\"", laravel::str::uuid())).collect();
        serde_json::from_str::<Archive>(&format!(
            r#"{{ "liquidsrs_archive": 1, "decks": [], "deleted": [{}] }}"#,
            uids.join(",")
        ))
        .unwrap()
    };

    assert_eq!(archives::check(&deleted(archives::MOST_DELETED), now), Ok(()));
    assert!(archives::check(&deleted(archives::MOST_DELETED + 1), now).is_err());
}
