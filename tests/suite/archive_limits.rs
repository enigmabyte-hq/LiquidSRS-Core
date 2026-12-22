//! Each check and limit on an archive, at its edge: the most it takes, and one more.

use app::actions::archives::{self, Archive, MOST_REVIEWS_PER_CARD};
use app::actions::cards::{LONGEST_HTML, LONGEST_TEXT};
use app::actions::decks::{LONGEST_DESCRIPTION, MOST_DECKS};
use app::actions::{Limit, Refusal};
use app::models::User;
use laravel::db;
use laravel::testing::prelude::*;
use laravel::time::{SignedDuration, Timestamp};
use proptest::prelude::*;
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

/// A deck both servers deleted counts as a new one when a card needs it back, and the deck that
/// card leaves makes room for it.
#[laravel::test]
async fn a_deck_made_again_counts_against_the_deck_limit(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let id = user.id;
    let others = MOST_DECKS - 1;
    let (spanish, extra) = (laravel::str::uuid(), laravel::str::uuid());
    let kept = card(json!({}));
    let mut before = archive(vec![json!({ "uid": spanish, "name": "Spanish", "cards": [kept] })]);
    before.deleted = vec![extra];
    archives::import(&user, &before).await.unwrap();
    db::query!(
        "INSERT INTO decks (user_id, name, created_at, updated_at)
         SELECT {id}, 'Deck ' || n, now(), now() FROM generate_series(1, {others}) n"
    )
    .statement()
    .await
    .unwrap();

    let mut merged = archive(vec![
        json!({ "uid": extra, "name": "Extra", "cards": [kept] }),
        deck(vec![]),
    ]);
    merged.deleted = vec![spanish];

    let error = archives::import(&user, &merged).await.unwrap_err();
    assert_eq!(Refusal::of(&error).and_then(Refusal::limit), Some(Limit::Decks));

    db::query!("DELETE FROM decks WHERE user_id = {id} AND name = 'Deck 1'")
        .statement()
        .await
        .unwrap();
    assert_eq!(archives::import(&user, &merged).await.unwrap().decks, 2);
    assert_eq!(user.decks().count().await.unwrap(), MOST_DECKS);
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

fn app_with_a_review_limit() -> Application {
    app::testing::configure()
        .with_envs([("MOST_REVIEWS_PER_DAY", "5")])
        .create()
}

async fn reviews_kept(user: &User) -> i64 {
    let id = user.id;

    db::query!("SELECT count(*) FROM card_history WHERE user_id = {id}")
        .select_as::<i64>()
        .await
        .unwrap()
        .remove(0)
}

/// One deck with one card, the same two every time, and these reviews of the card.
fn one_card(reviews: Value) -> Archive {
    serde_json::from_value(json!({ "liquidsrs_archive": 1, "decks": [{
        "uid": "018f0000-0000-7000-8000-000000000001",
        "name": "Spanish",
        "cards": [{
            "uid": "018f0000-0000-7000-8000-000000000002",
            "kind": "basic",
            "front": "hola",
            "back": "hello",
            "reviews": reviews,
        }],
    }] }))
    .unwrap()
}

/// The reviews a learner already has on a day count toward that day, whenever they arrived.
#[laravel::test(app = app_with_a_review_limit)]
async fn a_days_reviews_count_across_archives(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let today = laravel::now().timestamp();
    let earlier: Timestamp = "2020-01-01T12:00:00Z".parse().unwrap();

    for day in [today, earlier] {
        assert_eq!(
            archives::import(&user, &one_card(reviews(3, day)))
                .await
                .unwrap()
                .reviews,
            3
        );
        assert_eq!(
            archives::import(&user, &one_card(reviews(2, day)))
                .await
                .unwrap()
                .reviews,
            2
        );

        let error = archives::import(&user, &one_card(reviews(1, day))).await.unwrap_err();
        assert_eq!(Refusal::of(&error).and_then(Refusal::limit), Some(Limit::ReviewsPerDay));
    }
    assert_eq!(reviews_kept(&user).await, 10);

    // The day before still has room.
    let day_before = earlier.checked_sub(SignedDuration::from_hours(24)).unwrap();
    assert_eq!(
        archives::import(&user, &one_card(reviews(5, day_before)))
            .await
            .unwrap()
            .reviews,
        5
    );
}

/// The reviews of a card the learner deleted aren't kept, so they take no room.
#[laravel::test(app = app_with_a_review_limit)]
async fn a_deleted_cards_reviews_take_no_room(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let today = laravel::now().timestamp();
    let over_a_day = one_card(reviews(6, today));
    let mut deleted = archive(vec![]);
    deleted.deleted = vec![over_a_day.decks[0].cards[0].uid];
    archives::import(&user, &deleted).await.unwrap();

    let imported = archives::import(&user, &over_a_day).await.unwrap();
    assert_eq!((imported.cards, imported.reviews), (0, 0));
}

/// A card keeps up to the most reviews an archive may give one, over any number of archives.
#[laravel::test]
async fn a_cards_reviews_count_across_archives(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let earlier: Timestamp = "2020-01-01T00:00:00Z".parse().unwrap();
    let most = MOST_REVIEWS_PER_CARD;

    let first = one_card(reviews(most - 1, earlier));
    assert_eq!(archives::import(&user, &first).await.unwrap().reviews, most - 1);
    // The same archive again brings nothing new, so it has room.
    assert_eq!(archives::import(&user, &first).await.unwrap().reviews, 0);

    let error = archives::import(&user, &one_card(reviews(2, earlier)))
        .await
        .unwrap_err();
    assert!(Refusal::of(&error).is_some_and(|refusal| refusal.message().contains("reviews")));
    assert_eq!(reviews_kept(&user).await as usize, most - 1);

    assert_eq!(
        archives::import(&user, &one_card(reviews(1, earlier)))
            .await
            .unwrap()
            .reviews,
        1
    );
    assert_eq!(reviews_kept(&user).await as usize, most);
}

/// Text the database can't store and times before 1970 are refused by the check, in an archive
/// and for a card made or edited any other way.
#[laravel::test]
async fn an_archive_holds_only_what_can_be_stored(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let now = laravel::now().timestamp();
    let epoch: Timestamp = "1970-01-01T00:00:00Z".parse().unwrap();
    let before: Timestamp = "1969-12-31T23:59:59Z".parse().unwrap();
    let long_before: Timestamp = "-009000-01-01T00:00:00Z".parse().unwrap();
    let one = |fields: Value| archive(vec![deck(vec![card(fields)])]);
    let named = |fields: Value| {
        let mut named = deck(vec![]);
        named
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        archive(vec![named])
    };

    for refused in [
        one(json!({ "front": "a\u{0}b" })),
        one(json!({ "back": "\u{0}" })),
        one(json!({ "kind": "custom", "html": "<b>\u{0}</b>" })),
        named(json!({ "name": "Spa\u{0}nish" })),
        named(json!({ "description": "\u{0}" })),
        one(json!({ "reviews": reviews(1, before) })),
        one(json!({ "reviews": reviews(1, long_before) })),
        one(json!({ "updated_at": before })),
        named(json!({ "updated_at": before })),
    ] {
        assert!(archives::check(&refused, now).is_err(), "{refused:?}");
        let error = archives::import(&user, &refused).await.unwrap_err();
        assert!(Refusal::of(&error).is_some(), "{error}");
    }

    let earliest = archive(vec![json!({
        "uid": laravel::str::uuid(),
        "name": "Old",
        "updated_at": epoch,
        "cards": [card(json!({ "updated_at": epoch, "reviews": reviews(1, epoch) }))],
    })]);
    assert_eq!(archives::import(&user, &earliest).await.unwrap().reviews, 1);

    let note = |front: &str, back: &str, html: Option<&str>| app::actions::cards::NewCard {
        kind: if html.is_some() {
            app::models::CardKind::Custom
        } else {
            app::models::CardKind::Basic
        },
        front: front.to_owned(),
        back: back.to_owned(),
        html: html.map(str::to_owned),
    };
    assert!(app::actions::cards::check(&[note("a", "b", None)]).is_ok());
    for unstorable in [
        note("a\u{0}", "b", None),
        note("a", "\u{0}b", None),
        note("a", "b", Some("<i>\u{0}</i>")),
    ] {
        assert!(app::actions::cards::check(&[unstorable]).is_err());
    }
}

/// Deletes an archive lists are remembered once each, and listing them again is never refused.
#[laravel::test]
async fn listed_deletes_are_remembered_once(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let uids: Vec<_> = (0..300).map(|_| laravel::str::uuid()).collect();
    let listing = |uids: &[laravel::str::Uuid]| {
        serde_json::from_value::<Archive>(json!({ "liquidsrs_archive": 1, "decks": [], "deleted": uids })).unwrap()
    };
    let remembered = async || {
        let id = user.id;

        db::query!("SELECT count(*) FROM deleted_records WHERE user_id = {id}")
            .select_as::<i64>()
            .await
            .unwrap()
            .remove(0)
    };

    archives::import(&user, &listing(&uids[..200])).await.unwrap();
    assert_eq!(remembered().await, 200);
    archives::import(&user, &listing(&uids)).await.unwrap();
    assert_eq!(remembered().await, 300);
    archives::import(&user, &listing(&[])).await.unwrap();
    assert_eq!(remembered().await, 300);
}

/// Random archives, each bringing new reviews of two cards on three days or the last archive
/// again, against a model of how many reviews each day holds: an archive is taken whole when no
/// day would pass the limit and refused whole otherwise, so no day ever holds more.
#[laravel::test(app = app_with_a_review_limit)]
async fn imports_never_take_a_day_past_its_reviews(app: Application) {
    #[derive(Clone, Debug)]
    enum Step {
        /// For each of the two cards, how many new reviews on each of the three days.
        New([[usize; 3]; 2]),
        Again,
    }

    let _ = &app;
    let days: [Timestamp; 3] =
        ["2021-03-01T08:00:00Z", "2021-03-01T23:59:59Z", "2021-03-02T00:00:00Z"].map(|day| day.parse().unwrap());
    let day_of = [0usize, 0, 1];
    let steps = prop::collection::vec(
        prop_oneof![4 => prop::array::uniform2(prop::array::uniform3(0usize..3)).prop_map(Step::New), 1 => Just(Step::Again)],
        1..8,
    );

    for steps in crate::common::samples(steps) {
        let user = User::factory().create().await.unwrap();
        let cards = [laravel::str::uuid(), laravel::str::uuid()];
        let deck_uid = laravel::str::uuid();
        let mut kept = [0usize; 2];
        let mut last: Option<Archive> = None;

        for step in &steps {
            let (archive, adding) = match step {
                Step::New(counts) => {
                    let cards: Vec<Value> = cards
                        .iter()
                        .zip(counts)
                        .map(|(uid, counts)| {
                            let reviews: Vec<Value> = days
                                .iter()
                                .zip(counts)
                                .flat_map(|(day, count)| reviews(*count, *day).as_array().unwrap().clone())
                                .collect();

                            json!({ "uid": uid, "kind": "basic", "front": "Q", "back": "A", "reviews": reviews })
                        })
                        .collect();
                    let archive: Archive = serde_json::from_value(json!({
                        "liquidsrs_archive": 1,
                        "decks": [{ "uid": deck_uid, "name": "Deck", "cards": cards }],
                    }))
                    .unwrap();
                    let mut adding = [0usize; 2];
                    for counts in counts {
                        for (slot, count) in counts.iter().enumerate() {
                            adding[day_of[slot]] += count;
                        }
                    }

                    (archive, adding)
                }
                Step::Again => match &last {
                    Some(archive) => (archive.clone(), [0, 0]),
                    None => continue,
                },
            };
            let fits = kept.iter().zip(adding).all(|(kept, adding)| kept + adding <= 5);
            let outcome = archives::import(&user, &archive).await;

            match outcome {
                Ok(imported) => {
                    assert!(fits, "{steps:?} took {adding:?} on top of {kept:?}");
                    assert_eq!(imported.reviews, adding.iter().sum::<usize>(), "{steps:?}");
                    kept = [kept[0] + adding[0], kept[1] + adding[1]];
                    last = Some(archive);
                }
                Err(error) => {
                    assert!(!fits, "{steps:?} refused {adding:?} on top of {kept:?}: {error}");
                    assert_eq!(Refusal::of(&error).and_then(Refusal::limit), Some(Limit::ReviewsPerDay));
                }
            }
            assert_eq!(
                reviews_kept(&user).await as usize,
                kept.iter().sum::<usize>(),
                "{steps:?}"
            );
        }
    }
}

fn app_with_import_limits() -> Application {
    app::testing::configure()
        .with_envs([("MOST_REVIEWS_PER_LEARNER", "7"), ("MOST_DELETED_PER_LEARNER", "4")])
        .create()
}

/// An import may bring a learner up to the most reviews they may keep, over all their cards, and
/// no further. An archive that brings none is taken whatever they keep.
#[laravel::test(app = app_with_import_limits)]
async fn imports_stop_at_the_most_reviews_a_learner_keeps(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let earlier: Timestamp = "2020-01-01T00:00:00Z".parse().unwrap();
    let another_card = |count: usize| archive(vec![deck(vec![card(json!({ "reviews": reviews(count, earlier) }))])]);

    let first = one_card(reviews(4, earlier));
    assert_eq!(archives::import(&user, &first).await.unwrap().reviews, 4);

    let error = archives::import(&user, &another_card(4)).await.unwrap_err();
    assert_eq!(Refusal::of(&error).and_then(Refusal::limit), Some(Limit::Reviews));
    assert_eq!(reviews_kept(&user).await, 4, "a refused archive leaves nothing");

    assert_eq!(archives::import(&user, &another_card(3)).await.unwrap().reviews, 3);
    assert_eq!(reviews_kept(&user).await, 7);

    let error = archives::import(&user, &one_card(reviews(1, earlier)))
        .await
        .unwrap_err();
    assert_eq!(Refusal::of(&error).and_then(Refusal::limit), Some(Limit::Reviews));
    assert_eq!(archives::import(&user, &first).await.unwrap().reviews, 0);
}

/// An import may bring a learner up to the most deletes they may have remembered. One listed
/// twice counts once, and those already remembered take no room.
#[laravel::test(app = app_with_import_limits)]
async fn imports_stop_at_the_most_deletes_a_learner_remembers(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let uids: Vec<_> = (0..6).map(|_| laravel::str::uuid()).collect();
    let listing = |uids: &[laravel::str::Uuid]| {
        serde_json::from_value::<Archive>(json!({ "liquidsrs_archive": 1, "decks": [], "deleted": uids })).unwrap()
    };
    let remembered = async || {
        let id = user.id;

        db::query!("SELECT count(*) FROM deleted_records WHERE user_id = {id}")
            .select_as::<i64>()
            .await
            .unwrap()
            .remove(0)
    };

    archives::import(&user, &listing(&[uids[0], uids[0], uids[1]]))
        .await
        .unwrap();
    assert_eq!(remembered().await, 2);

    let error = archives::import(&user, &listing(&uids[..5])).await.unwrap_err();
    assert_eq!(Refusal::of(&error).and_then(Refusal::limit), Some(Limit::Deleted));
    assert_eq!(remembered().await, 2);

    archives::import(&user, &listing(&uids[..4])).await.unwrap();
    assert_eq!(remembered().await, 4);

    let error = archives::import(&user, &listing(&uids[4..5])).await.unwrap_err();
    assert_eq!(Refusal::of(&error).and_then(Refusal::limit), Some(Limit::Deleted));
    archives::import(&user, &listing(&uids[..4])).await.unwrap();
    archives::import(&user, &listing(&[])).await.unwrap();
    assert_eq!(remembered().await, 4);
}

/// Random archives, each bringing some new reviews of two cards and listing some deletes, new or
/// listed before, against a model of what the learner keeps: an archive is taken whole when both
/// totals stay within what the learner may have, and otherwise leaves everything as it was.
#[laravel::test(app = app_with_import_limits)]
async fn imports_never_take_a_learner_past_what_they_may_keep(app: Application) {
    let _ = &app;
    let earlier: Timestamp = "2020-01-01T00:00:00Z".parse().unwrap();
    // New reviews for each of two cards, deletes never listed before, and deletes listed before.
    let step = (prop::array::uniform2(0usize..4), 0usize..3, 0usize..3);

    for steps in crate::common::samples(prop::collection::vec(step, 1..8)) {
        let user = User::factory().create().await.unwrap();
        let id = user.id;
        let cards = [laravel::str::uuid(), laravel::str::uuid()];
        let deck_uid = laravel::str::uuid();
        let mut reviews_model = 0usize;
        let mut deleted_model: Vec<laravel::str::Uuid> = Vec::new();

        for (new_reviews, new_deletes, old_deletes) in &steps {
            let cards: Vec<Value> = cards
                .iter()
                .zip(new_reviews)
                .map(|(uid, count)| {
                    json!({ "uid": uid, "kind": "basic", "front": "Q", "back": "A", "reviews": reviews(*count, earlier) })
                })
                .collect();
            let fresh: Vec<_> = (0..*new_deletes).map(|_| laravel::str::uuid()).collect();
            let listed: Vec<_> = fresh
                .iter()
                .chain(deleted_model.iter().take(*old_deletes))
                .copied()
                .collect();
            let archive: Archive = serde_json::from_value(json!({
                "liquidsrs_archive": 1,
                "deleted": listed,
                "decks": [{ "uid": deck_uid, "name": "Deck", "cards": cards }],
            }))
            .unwrap();
            let adding: usize = new_reviews.iter().sum();
            let reviews_fit = adding == 0 || reviews_model + adding <= 7;
            let deletes_fit = fresh.is_empty() || deleted_model.len() + fresh.len() <= 4;

            match archives::import(&user, &archive).await {
                Ok(imported) => {
                    assert!(reviews_fit && deletes_fit, "{steps:?}");
                    assert_eq!(imported.reviews, adding, "{steps:?}");
                    reviews_model += adding;
                    deleted_model.extend(fresh);
                }
                Err(error) => {
                    let limit = Refusal::of(&error).and_then(Refusal::limit);
                    assert!(
                        (limit == Some(Limit::Deleted) && !deletes_fit)
                            || (limit == Some(Limit::Reviews) && !reviews_fit),
                        "{steps:?}: {error}"
                    );
                }
            }

            assert_eq!(reviews_kept(&user).await as usize, reviews_model, "{steps:?}");
            let remembered = db::query!("SELECT count(*) FROM deleted_records WHERE user_id = {id}")
                .select_as::<i64>()
                .await
                .unwrap()
                .remove(0);
            assert_eq!(remembered as usize, deleted_model.len(), "{steps:?}");
        }
    }
}
