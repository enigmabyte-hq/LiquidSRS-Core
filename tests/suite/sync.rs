//! Syncing two servers. A model-based test plays random changes on two servers, here two learners,
//! with syncs in between, and checks that after a last sync both have the same decks, cards and
//! reviews, that nothing either deleted came back, and that nothing was lost that wasn't deleted.

use std::collections::{BTreeMap, BTreeSet};

use app::actions::archives::{self, Imported};
use app::actions::cards::{self, CardEdit, NewCard};
use app::actions::{decks, reviews, sync};
use app::models::{Card, CardKind, CardSource, Deck, DeletedRecord, SyncLink, User};
use app::support::names::Name;
use app::support::scheduling::Grade;
use laravel::http::client;
use laravel::str::Uuid;
use laravel::testing::prelude::*;
use proptest::prelude::*;

use crate::common::samples;

#[derive(Clone, Debug)]
enum Step {
    Create { side: usize, deck: usize, text: u8 },
    Edit { side: usize, pick: usize, text: u8 },
    Delete { side: usize, pick: usize },
    DeleteDeck { side: usize, pick: usize },
    Rename { side: usize, pick: usize },
    Review { side: usize, pick: usize, grade: Grade },
    Sync { from: usize },
}

fn step() -> impl Strategy<Value = Step> {
    let side = 0usize..2;
    let pick = 0usize..8;
    let grade = prop::sample::select(vec![Grade::Again, Grade::Hard, Grade::Good, Grade::Easy]);

    prop_oneof![
        4 => (side.clone(), 0usize..2, any::<u8>()).prop_map(|(side, deck, text)| Step::Create { side, deck, text }),
        2 => (side.clone(), pick.clone(), any::<u8>()).prop_map(|(side, pick, text)| Step::Edit { side, pick, text }),
        1 => (side.clone(), pick.clone()).prop_map(|(side, pick)| Step::Delete { side, pick }),
        1 => (side.clone(), pick.clone()).prop_map(|(side, pick)| Step::DeleteDeck { side, pick }),
        1 => (side.clone(), pick.clone()).prop_map(|(side, pick)| Step::Rename { side, pick }),
        3 => (side.clone(), pick, grade).prop_map(|(side, pick, grade)| Step::Review { side, pick, grade }),
        2 => side.prop_map(|from| Step::Sync { from }),
    ]
}

/// What a learner has, by uid: each deck's name, and each card's sides and reviews.
type View = BTreeMap<Uuid, (String, BTreeMap<Uuid, (String, String, BTreeSet<Uuid>)>)>;

async fn view(user: &User) -> View {
    archives::export(user)
        .await
        .unwrap()
        .decks
        .into_iter()
        .map(|deck| {
            let cards = deck
                .cards
                .into_iter()
                .map(|card| {
                    let reviews = card.reviews.iter().map(|review| review.uid).collect();
                    (card.uid, (card.front, card.back, reviews))
                })
                .collect();
            (deck.uid, (deck.name, cards))
        })
        .collect()
}

async fn deleted(user: &User) -> BTreeSet<Uuid> {
    DeletedRecord::query()
        .filter(DeletedRecord::user_id.eq(user.id))
        .get()
        .await
        .unwrap()
        .into_iter()
        .map(|record| record.uid)
        .collect()
}

/// One sync started on `from`: it imports the other's archive, then the other imports its own.
async fn sync_from(from: &User, to: &User) -> (Imported, Imported) {
    let here = archives::import(from, &archives::export(to).await.unwrap())
        .await
        .unwrap();
    let there = archives::import(to, &archives::export(from).await.unwrap())
        .await
        .unwrap();

    (here, there)
}

async fn picked<T>(items: Vec<T>, pick: usize) -> Option<T> {
    let count = items.len();
    (count > 0).then(|| items.into_iter().nth(pick % count)).flatten()
}

async fn cards_of(user: &User) -> Vec<Card> {
    Card::query()
        .filter(Card::user_id.eq(user.id))
        .order_by(Card::id)
        .get()
        .await
        .unwrap()
}

async fn decks_of(user: &User) -> Vec<Deck> {
    Deck::query()
        .filter(Deck::user_id.eq(user.id))
        .order_by(Deck::id)
        .get()
        .await
        .unwrap()
}

#[laravel::test]
async fn two_servers_that_sync_end_up_the_same(app: Application) {
    let steps = prop::collection::vec(step(), 1..30);

    for (case, steps) in samples(steps).enumerate() {
        app.travel_back();
        app.travel((10 * case as i64).days());

        let sides = [
            User::factory().create().await.unwrap(),
            User::factory().create().await.unwrap(),
        ];
        let mut made: BTreeSet<Uuid> = BTreeSet::new();
        let mut renames = 0u32;

        for step in &steps {
            app.travel(1.minute());

            match *step {
                Step::Create { side, deck, text } => {
                    let user = &sides[side];
                    let deck = decks::find_or_create(user, &Name::new(["Spanish", "French"][deck]).unwrap())
                        .await
                        .unwrap();
                    let note = NewCard {
                        front: format!("front {text}"),
                        back: format!("back {text}"),
                        ..NewCard::default()
                    };
                    for card in cards::create(&deck, cards::checked(vec![note]).unwrap(), CardSource::Web)
                        .await
                        .unwrap()
                    {
                        made.insert(card.uid);
                    }
                }
                Step::Edit { side, pick, text } => {
                    let user = &sides[side];
                    if let Some(card) = picked(cards_of(user).await, pick).await {
                        let edit = CardEdit {
                            front: format!("edited {text}"),
                            back: format!("{} {side}", card.back),
                            html: None,
                        };
                        cards::update(user, card.id, &edit).await.unwrap();
                    }
                }
                Step::Delete { side, pick } => {
                    let user = &sides[side];
                    if let Some(card) = picked(cards_of(user).await, pick).await {
                        assert!(cards::delete(user, card.id).await.unwrap());
                    }
                }
                Step::DeleteDeck { side, pick } => {
                    let user = &sides[side];
                    if let Some(deck) = picked(decks_of(user).await, pick).await {
                        assert!(decks::delete(user, deck.id).await.unwrap());
                    }
                }
                Step::Rename { side, pick } => {
                    let user = &sides[side];
                    if let Some(deck) = picked(decks_of(user).await, pick).await {
                        renames += 1;
                        let name = Name::new(&format!("Renamed {renames}")).unwrap();
                        decks::update(user, deck.id, &name, None).await.unwrap();
                    }
                }
                Step::Review { side, pick, grade } => {
                    let user = &sides[side];
                    if let Some(card) = picked(cards_of(user).await, pick).await {
                        reviews::record(user, card.id, grade, CardSource::Mcp).await.unwrap();
                    }
                }
                Step::Sync { from } => {
                    sync_from(&sides[from], &sides[1 - from]).await;
                }
            }
        }

        app.travel(1.minute());
        sync_from(&sides[0], &sides[1]).await;

        let views = [view(&sides[0]).await, view(&sides[1]).await];
        assert_eq!(views[0], views[1], "{steps:?}");

        let gone: BTreeSet<Uuid> = deleted(&sides[0])
            .await
            .union(&deleted(&sides[1]).await)
            .copied()
            .collect();
        let kept: BTreeSet<Uuid> = views[0]
            .iter()
            .flat_map(|(deck, (_, cards))| std::iter::once(*deck).chain(cards.keys().copied()))
            .collect();
        assert!(kept.is_disjoint(&gone), "a deleted deck or card came back: {steps:?}");

        let cards: BTreeSet<Uuid> = views[0].values().flat_map(|(_, cards)| cards.keys().copied()).collect();
        let lost: Vec<&Uuid> = made
            .iter()
            .filter(|uid| !gone.contains(uid) && !cards.contains(uid))
            .collect();
        assert!(lost.is_empty(), "cards were lost without a delete: {lost:?} {steps:?}");

        assert_eq!(
            sync_from(&sides[0], &sides[1]).await,
            (Imported::default(), Imported::default()),
            "{steps:?}"
        );
    }
}

/// Two servers that each made a deck of the same name end up with one deck, under the smaller uid.
#[laravel::test]
async fn decks_of_the_same_name_become_one(app: Application) {
    let _ = &app;
    let here = User::factory().create().await.unwrap();
    let there = User::factory().create().await.unwrap();
    let spanish = Name::new("Spanish").unwrap();
    let ours = decks::find_or_create(&here, &spanish).await.unwrap();
    let theirs = decks::find_or_create(&there, &spanish).await.unwrap();

    sync_from(&here, &there).await;

    let uids: Vec<Uuid> = view(&here).await.keys().copied().collect();
    assert_eq!(uids, vec![ours.uid.min(theirs.uid)]);
    assert_eq!(view(&here).await, view(&there).await);
}

/// The later of two edits to a card wins on both servers.
#[laravel::test]
async fn the_later_edit_wins(app: Application) {
    let here = User::factory().create().await.unwrap();
    let there = User::factory().create().await.unwrap();
    let deck = decks::find_or_create(&here, &Name::new("Spanish").unwrap())
        .await
        .unwrap();
    let note = NewCard {
        front: "hola".to_owned(),
        back: "hello".to_owned(),
        ..NewCard::default()
    };
    let card = cards::create(&deck, cards::checked(vec![note]).unwrap(), CardSource::Web)
        .await
        .unwrap()
        .remove(0);
    sync_from(&here, &there).await;
    let copy = Card::first_where(Card::user_id.eq(there.id)).await.unwrap().unwrap();

    app.travel(1.minute());
    let edit = |front: &str| CardEdit {
        front: front.to_owned(),
        back: "hello".to_owned(),
        html: None,
    };
    cards::update(&there, copy.id, &edit("buenas")).await.unwrap();
    app.travel(1.minute());
    cards::update(&here, card.id, &edit("buenos días")).await.unwrap();

    sync_from(&there, &here).await;

    for user in [&here, &there] {
        let front = Card::first_where(Card::user_id.eq(user.id))
            .await
            .unwrap()
            .unwrap()
            .front;
        assert_eq!(front, "buenos días");
    }
}

#[laravel::test]
async fn the_archive_api_takes_a_learners_token(app: Application) {
    let (user, token) = crate::common::learner().await;
    let deck = decks::find_or_create(&user, &Name::new("Spanish").unwrap())
        .await
        .unwrap();

    app.get("/api/v1/archive").await.assert_status(401);
    app.get("/api/v1/archive").token("not a token").await.assert_status(401);

    let archive = app.get("/api/v1/archive").token(&token).await;
    archive.assert_ok();
    assert_eq!(archive.json()["decks"][0]["uid"], deck.uid.to_string());

    let other = laravel::str::uuid();
    let imported = app
        .post("/api/v1/archive")
        .token(&token)
        .json(json!({ "liquidsrs_archive": 1, "decks": [{ "uid": other, "name": "French", "cards": [] }] }))
        .await;
    imported.assert_ok();
    assert_eq!(imported.json()["decks"], 1);

    app.post("/api/v1/archive")
        .token(&token)
        .json(json!({ "liquidsrs_archive": 2, "decks": [] }))
        .await
        .assert_status(422);
    app.post("/api/v1/archive")
        .token(&token)
        .json(json!({ "decks": "no" }))
        .await
        .assert_status(422);

    let (stranger, _) = crate::common::learner().await;
    assert!(view(&stranger).await.is_empty());
    assert_eq!(view(&user).await.len(), 2);
}

/// The archive answers a request without a learner's token before it reads what the request
/// sends, whatever that is.
#[laravel::test]
async fn the_archive_answers_a_request_without_a_token_before_reading_it(app: Application) {
    app.post("/api/v1/archive")
        .body("{ not an archive")
        .header("content-type", "application/json")
        .await
        .assert_status(401);
    app.post("/api/v1/archive")
        .token("not a token")
        .body("{ not an archive")
        .header("content-type", "application/json")
        .await
        .assert_status(401);
}

/// Random bodies under any content type, sent with no token or an unknown one, are all answered
/// 401 and change nothing.
#[laravel::test]
async fn any_body_without_a_learners_token_is_answered_401(app: Application) {
    let (user, _) = crate::common::learner().await;
    let requests = (
        proptest::option::of("[ -~]{0,40}"),
        prop_oneof![
            Just("application/json"),
            Just("application/x-www-form-urlencoded"),
            Just("multipart/form-data; boundary=x"),
            Just("text/plain"),
        ],
        prop_oneof![
            "[ -~]{0,200}",
            Just(r#"{ "liquidsrs_archive": 1, "decks": [{ "name": "French" }] }"#.to_owned()),
            Just("--x\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nb\r\n--x--\r\n".to_owned()),
        ],
    );

    for (token, content_type, body) in samples(requests) {
        app.travel(1.minute());
        let mut request = app
            .post("/api/v1/archive")
            .body(body.clone())
            .header("content-type", content_type);
        if let Some(token) = &token {
            request = request.token(token);
        }

        let response = request.await;
        assert_eq!(response.status(), 401, "{token:?} {content_type} {body:?}");
    }
    assert!(view(&user).await.is_empty());
    assert_eq!(Deck::query().count().await.unwrap(), 0);
}

/// An archive goes through the API exactly as another server exported it: an empty back on a
/// cloze card stays a string, and HTML keeps its spacing.
#[laravel::test]
async fn an_exported_archive_arrives_as_it_was_sent(app: Application) {
    let (here, here_token) = crate::common::learner().await;
    let (there, there_token) = crate::common::learner().await;
    let deck = decks::find_or_create(&here, &Name::new("Biology").unwrap())
        .await
        .unwrap();
    let notes = vec![
        NewCard {
            kind: CardKind::Cloze,
            front: "{{c1::DNA}} makes RNA.".to_owned(),
            ..NewCard::default()
        },
        NewCard {
            kind: CardKind::Custom,
            front: "A cell".to_owned(),
            html: Some("  <p>Cell</p>\n".to_owned()),
            ..NewCard::default()
        },
    ];
    cards::create(&deck, cards::checked(notes).unwrap(), CardSource::Web)
        .await
        .unwrap();

    let exported = app.get("/api/v1/archive").token(&here_token).await;
    exported.assert_ok();
    let imported = app
        .post("/api/v1/archive")
        .token(&there_token)
        .body(exported.text())
        .header("content-type", "application/json")
        .await;

    imported.assert_ok();
    assert_eq!(imported.json()["cards"], 2);
    let html = |cards: Vec<Card>| cards.into_iter().map(|card| (card.back, card.html)).collect::<Vec<_>>();
    assert_eq!(html(cards_of(&there).await), html(cards_of(&here).await));
}

#[laravel::test]
async fn the_version_names_the_archive(app: Application) {
    assert_eq!(app.get("/api/v1/version").await.json()["archive"], "/api/v1/archive");
}

/// Linking checks the other server first, and a sync pulls its archive, then sends this one.
#[laravel::test]
async fn a_learner_links_another_server_and_syncs(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    decks::find_or_create(&user, &Name::new("Spanish").unwrap())
        .await
        .unwrap();
    let remote_deck = laravel::str::uuid();

    let http = client::fake()
        .with("not-liquidsrs.example/*", json!({ "hello": "world" }))
        .with(
            "sync.example/api/v1/version",
            json!({ "api": "v1", "app": "0.2.0", "mcp": "/mcp", "archive": "/api/v1/archive" }),
        )
        .with(
            "sync.example/api/v1/archive",
            client::sequence()
                .push(
                    json!({ "liquidsrs_archive": 1, "decks": [{ "uid": remote_deck, "name": "French", "cards": [] }] }),
                )
                .push(json!({ "decks": 1, "cards": 0, "reviews": 0, "updated": 0, "deleted": 0 })),
        );

    for url in [
        "http://sync.example",
        "https://user@sync.example",
        "ftp://sync.example",
        "https://sync.example/?x",
    ] {
        let error = sync::link(&user, url, "token").await.unwrap_err();
        assert_eq!(error.status(), 422, "{url}");
    }
    assert!(
        sync::link(&user, "https://not-liquidsrs.example", "token")
            .await
            .is_err()
    );
    assert!(sync::run(&user).await.unwrap().is_none());

    let link = sync::link(&user, "https://sync.example/", "secret-token")
        .await
        .unwrap();
    assert_eq!(link.url, "https://sync.example");

    let synced = sync::run(&user).await.unwrap().unwrap();
    assert_eq!((synced.here.decks, synced.there.decks), (1, 1));
    assert_eq!(view(&user).await.len(), 2);

    let link = SyncLink::first_where(SyncLink::user_id.eq(user.id))
        .await
        .unwrap()
        .unwrap();
    assert!(link.last_synced_at.is_some());
    assert_eq!(&*link.token, "secret-token");
    http.assert_sent(|request| {
        request.url().ends_with("/api/v1/archive")
            && request.method() == "POST"
            && request.header("authorization") == Some("Bearer secret-token")
    });
}

#[laravel::test]
async fn a_refused_sync_says_why(app: Application) {
    let _ = &app;
    let user = User::factory().create().await.unwrap();
    let _http = client::fake()
        .with(
            "sync.example/api/v1/version",
            json!({ "api": "v1", "archive": "/api/v1/archive" }),
        )
        .with("sync.example/api/v1/archive", 401);

    sync::link(&user, "https://sync.example", "old-token").await.unwrap();
    let error = sync::run(&user).await.unwrap_err();

    assert!(error.to_string().contains("didn't accept the token"), "{error}");
}

/// When the other server's deck takes a name a different deck here still has, both decks stay,
/// the new one under a numbered name, rather than mixing their cards.
#[laravel::test]
async fn a_name_another_deck_has_is_numbered(app: Application) {
    let _ = &app;
    let here = User::factory().create().await.unwrap();
    let long = "x".repeat(Name::LONGEST);
    let deck = decks::find_or_create(&here, &Name::new(&long).unwrap()).await.unwrap();

    let imported = archives::import(
        &here,
        &serde_json::from_value(json!({ "liquidsrs_archive": 1, "decks": [
            { "uid": deck.uid, "name": "Renamed there", "updated_at": "2020-01-01T00:00:00Z" },
            { "uid": laravel::str::uuid(), "name": long },
        ] }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!((imported.decks, imported.updated), (1, 0));
    let names: BTreeSet<String> = view(&here).await.into_values().map(|(name, _)| name).collect();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&long));
    assert!(
        names
            .iter()
            .any(|name| name.ends_with(" (2)") && name.chars().count() == Name::LONGEST)
    );
}

/// An archive that changed a card later, but to what this server already has, changes nothing.
#[laravel::test]
async fn a_later_copy_of_the_same_card_changes_nothing(app: Application) {
    let here = User::factory().create().await.unwrap();
    let there = User::factory().create().await.unwrap();
    let deck = decks::find_or_create(&here, &Name::new("Spanish").unwrap())
        .await
        .unwrap();
    let note = NewCard {
        front: "hola".to_owned(),
        back: "hello".to_owned(),
        ..NewCard::default()
    };
    cards::create(&deck, cards::checked(vec![note]).unwrap(), CardSource::Web)
        .await
        .unwrap();
    sync_from(&here, &there).await;

    app.travel(1.minute());
    let mut later = serde_json::to_value(archives::export(&here).await.unwrap()).unwrap();
    let card = &mut later["decks"][0]["cards"][0];
    card["updated_at"] = json!(laravel::now().timestamp());
    let imported = archives::import(&there, &serde_json::from_value(later).unwrap())
        .await
        .unwrap();

    assert_eq!(imported, Imported::default());
}

/// `sync:link` asks for the token, checks the server and remembers it; a server that isn't
/// LiquidSRS is refused.
#[laravel::test]
async fn the_link_command_asks_for_the_token(app: Application) {
    let user = User::factory().create().await.unwrap();
    let _http = client::fake()
        .with(
            "sync.example/api/v1/version",
            json!({ "api": "v1", "archive": "/api/v1/archive" }),
        )
        .with("elsewhere.example/*", json!({ "hello": "world" }));

    app.command_args([
        "sync:link",
        user.email.as_str(),
        "--server",
        "https://elsewhere.example",
    ])
    .expects_password("Token from the other server", "secret")
    .await
    .assert_exit_code(1);
    app.command_args(["sync:link", user.email.as_str(), "--server", "https://sync.example"])
        .expects_password("Token from the other server", "secret")
        .await
        .assert_successful();

    let link = SyncLink::first_where(SyncLink::user_id.eq(user.id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (link.url.as_str(), link.token.as_str()),
        ("https://sync.example", "secret")
    );
}
