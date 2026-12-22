//! Syncing two servers. A model-based test plays random changes on two servers, here two learners,
//! with syncs in between, and checks that after a last sync both have the same decks, cards and
//! reviews, that nothing either deleted came back, and that nothing was lost that wasn't deleted.
//! A card both servers have had is lost only when a learner deletes it, or a deck it is in.

use std::collections::{BTreeMap, BTreeSet};

use app::actions::archives::{self, Imported};
use app::actions::cards::{self, CardEdit, NewCard};
use app::actions::{decks, reviews, sync};
use app::models::{Card, CardKind, CardSource, Deck, DeletedRecord, Review, SyncLink, User};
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
    Move { side: usize, pick: usize, into: usize },
    Merge { side: usize, pick: usize, into: usize },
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
        2 => (side.clone(), pick.clone(), pick.clone())
            .prop_map(|(side, pick, into)| Step::Move { side, pick, into }),
        2 => (side.clone(), pick.clone(), pick.clone())
            .prop_map(|(side, pick, into)| Step::Merge { side, pick, into }),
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

/// Moves every card of a deck into another and deletes the deck, as merging two decks does.
async fn merge(user: &User, from: &Deck, into: &Deck) {
    for card in cards_of(user).await.into_iter().filter(|card| card.deck_id == from.id) {
        assert!(cards::move_to(user, card.id, into.id).await.unwrap());
    }
    assert!(decks::delete(user, from.id).await.unwrap());
}

async fn uids_of(user: &User) -> BTreeSet<Uuid> {
    cards_of(user).await.into_iter().map(|card| card.uid).collect()
}

/// Every review a learner has, with the card it is of.
async fn reviews_of(user: &User) -> BTreeMap<Uuid, Uuid> {
    let cards: BTreeMap<u64, Uuid> = cards_of(user)
        .await
        .into_iter()
        .map(|card| (card.id, card.uid))
        .collect();
    Review::query()
        .filter(Review::user_id.eq(user.id))
        .get()
        .await
        .unwrap()
        .into_iter()
        .map(|review| (review.uid, cards[&review.card_id]))
        .collect()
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
        let mut on_both: BTreeSet<Uuid> = BTreeSet::new();
        let mut removed: BTreeSet<Uuid> = BTreeSet::new();
        let mut recorded: BTreeMap<Uuid, Uuid> = BTreeMap::new();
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
                        removed.insert(card.uid);
                    }
                }
                Step::DeleteDeck { side, pick } => {
                    let user = &sides[side];
                    if let Some(deck) = picked(decks_of(user).await, pick).await {
                        let inside = cards_of(user).await.into_iter().filter(|card| card.deck_id == deck.id);
                        removed.extend(inside.map(|card| card.uid));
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
                Step::Move { side, pick, into } => {
                    let user = &sides[side];
                    if let (Some(card), Some(deck)) = (
                        picked(cards_of(user).await, pick).await,
                        picked(decks_of(user).await, into).await,
                    ) {
                        assert!(cards::move_to(user, card.id, deck.id).await.unwrap());
                    }
                }
                Step::Merge { side, pick, into } => {
                    let user = &sides[side];
                    if let (Some(from), Some(into)) = (
                        picked(decks_of(user).await, pick).await,
                        picked(decks_of(user).await, into).await,
                    ) && from.id != into.id
                    {
                        merge(user, &from, &into).await;
                    }
                }
                Step::Review { side, pick, grade } => {
                    let user = &sides[side];
                    if let Some(card) = picked(cards_of(user).await, pick).await {
                        reviews::record(user, card.id, grade, CardSource::Mcp).await.unwrap();
                        recorded.extend(reviews_of(user).await);
                    }
                }
                Step::Sync { from } => {
                    sync_from(&sides[from], &sides[1 - from]).await;
                    let there = uids_of(&sides[1]).await;
                    on_both.extend(uids_of(&sides[0]).await.intersection(&there));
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
        let lost: Vec<&Uuid> = on_both
            .iter()
            .filter(|uid| !removed.contains(uid) && !cards.contains(uid))
            .collect();
        assert!(lost.is_empty(), "cards nobody deleted were lost: {lost:?} {steps:?}");
        let kept = reviews_of(&sides[0]).await;
        let lost: Vec<&Uuid> = recorded
            .iter()
            .filter(|(review, card)| cards.contains(card) && !kept.contains_key(review))
            .map(|(review, _)| review)
            .collect();
        assert!(lost.is_empty(), "reviews were lost: {lost:?} {steps:?}");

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

async fn add_card(user: &User, deck: &str, front: &str) -> Card {
    let deck = decks::find_or_create(user, &Name::new(deck).unwrap()).await.unwrap();
    let note = NewCard {
        front: front.to_owned(),
        back: "answer".to_owned(),
        ..NewCard::default()
    };
    cards::create(&deck, cards::checked(vec![note]).unwrap(), CardSource::Web)
        .await
        .unwrap()
        .remove(0)
}

async fn deck_named(user: &User, name: &str) -> Deck {
    Deck::first_where(Deck::user_id.eq(user.id) & Deck::name.eq(name))
        .await
        .unwrap()
        .unwrap()
}

/// What each deck holds, by name.
async fn layout(user: &User) -> BTreeMap<String, BTreeSet<String>> {
    view(user)
        .await
        .into_values()
        .map(|(name, cards)| (name, cards.into_values().map(|(front, _, _)| front).collect()))
        .collect()
}

fn holds(deck: &str, fronts: &[&str]) -> BTreeMap<String, BTreeSet<String>> {
    BTreeMap::from([(deck.to_owned(), fronts.iter().map(|&front| front.to_owned()).collect())])
}

/// Two servers with the same two decks: "Spanish" holds "uno" and "Extra" holds "tres".
async fn two_decks_on_two_servers(app: &Application) -> [User; 2] {
    let sides = [
        User::factory().create().await.unwrap(),
        User::factory().create().await.unwrap(),
    ];
    add_card(&sides[0], "Spanish", "uno").await;
    add_card(&sides[0], "Extra", "tres").await;
    sync_from(&sides[0], &sides[1]).await;
    app.travel(1.minute());

    sides
}

/// A card moved on one server follows on the other, and an archive from before the move doesn't
/// put it back, whichever of them starts the sync.
#[laravel::test]
async fn a_moved_card_stays_where_it_was_moved(app: Application) {
    for starts in [0, 1] {
        let sides = two_decks_on_two_servers(&app).await;
        let moved = cards_of(&sides[0]).await.into_iter().find(|card| card.front == "tres");
        let spanish = deck_named(&sides[0], "Spanish").await;
        cards::move_to(&sides[0], moved.unwrap().id, spanish.id).await.unwrap();

        for round in 1..=2 {
            app.travel(1.minute());
            sync_from(&sides[starts], &sides[1 - starts]).await;

            for user in &sides {
                let mut expected = holds("Spanish", &["tres", "uno"]);
                expected.extend(holds("Extra", &[]));
                assert_eq!(layout(user).await, expected, "round {round}");
            }
        }
    }
}

/// Merging two decks on one server keeps their cards on both, with a review and an edit the
/// other server made before it heard of the merge, whichever of them starts the sync.
#[laravel::test]
async fn merged_decks_keep_their_cards_on_both_servers(app: Application) {
    for starts in [0, 1] {
        let sides = two_decks_on_two_servers(&app).await;
        let copy = Card::first_where(Card::user_id.eq(sides[1].id) & Card::front.eq("tres"))
            .await
            .unwrap()
            .unwrap();
        reviews::record(&sides[1], copy.id, Grade::Good, CardSource::Mcp)
            .await
            .unwrap();
        merge(
            &sides[0],
            &deck_named(&sides[0], "Extra").await,
            &deck_named(&sides[0], "Spanish").await,
        )
        .await;
        app.travel(1.minute());
        let edit = CardEdit {
            front: "tres".to_owned(),
            back: "three".to_owned(),
            html: None,
        };
        cards::update(&sides[1], copy.id, &edit).await.unwrap();

        for round in 1..=3 {
            app.travel(1.minute());
            sync_from(&sides[starts], &sides[1 - starts]).await;

            for user in &sides {
                assert_eq!(layout(user).await, holds("Spanish", &["tres", "uno"]), "round {round}");
                assert_eq!(reviews_of(user).await.len(), 1, "round {round}");
                let card = Card::first_where(Card::user_id.eq(user.id) & Card::uid.eq(copy.uid))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(card.back, "three", "round {round}");
            }
        }
    }
}

/// When each server merged the decks into the one the other let go of, the cards stay together
/// in a deck of their own.
#[laravel::test]
async fn decks_merged_opposite_ways_keep_their_cards(app: Application) {
    let sides = two_decks_on_two_servers(&app).await;
    for (user, from, into) in [(&sides[0], "Extra", "Spanish"), (&sides[1], "Spanish", "Extra")] {
        merge(user, &deck_named(user, from).await, &deck_named(user, into).await).await;
    }

    for _ in 0..2 {
        app.travel(1.minute());
        sync_from(&sides[0], &sides[1]).await;

        assert_eq!(layout(&sides[0]).await, holds("Extra", &["tres", "uno"]));
        assert_eq!(view(&sides[0]).await, view(&sides[1]).await);
    }
}

/// Deleting a deck still deletes the cards left in it on both servers, and a card taken out of it
/// first stays.
#[laravel::test]
async fn a_deleted_deck_takes_only_the_cards_left_in_it(app: Application) {
    let sides = two_decks_on_two_servers(&app).await;
    add_card(&sides[0], "Extra", "cuatro").await;
    sync_from(&sides[0], &sides[1]).await;
    app.travel(1.minute());
    let tres = Card::first_where(Card::user_id.eq(sides[0].id) & Card::front.eq("tres"))
        .await
        .unwrap()
        .unwrap();
    cards::move_to(&sides[0], tres.id, deck_named(&sides[0], "Spanish").await.id)
        .await
        .unwrap();
    decks::delete(&sides[0], deck_named(&sides[0], "Extra").await.id)
        .await
        .unwrap();

    for _ in 0..2 {
        app.travel(1.minute());
        sync_from(&sides[0], &sides[1]).await;

        for user in &sides {
            assert_eq!(layout(user).await, holds("Spanish", &["tres", "uno"]));
        }
    }
}

/// A server on an earlier version can list a card and remember it as deleted at once. The card
/// stays, here and in what this server sends.
#[laravel::test]
async fn a_card_listed_and_remembered_as_deleted_stays(app: Application) {
    let sides = two_decks_on_two_servers(&app).await;
    let tres = Card::first_where(Card::user_id.eq(sides[1].id) & Card::front.eq("tres"))
        .await
        .unwrap()
        .unwrap();
    let mut earlier = archives::export(&sides[0]).await.unwrap();
    earlier.deleted.push(tres.uid);
    archives::import(&sides[1], &earlier).await.unwrap();
    assert!(uids_of(&sides[1]).await.contains(&tres.uid));

    laravel::model::create!(DeletedRecord {
        user_id: sides[1].id,
        uid: tres.uid,
        deleted_at: laravel::now().timestamp(),
    })
    .await
    .unwrap();
    assert!(!archives::export(&sides[1]).await.unwrap().deleted.contains(&tres.uid));
    app.travel(1.minute());
    let copy = Card::first_where(Card::user_id.eq(sides[0].id) & Card::uid.eq(tres.uid))
        .await
        .unwrap()
        .unwrap();
    reviews::record(&sides[0], copy.id, Grade::Good, CardSource::Mcp)
        .await
        .unwrap();
    sync_from(&sides[0], &sides[1]).await;

    for user in &sides {
        assert!(uids_of(user).await.contains(&tres.uid));
        assert_eq!(reviews_of(user).await.len(), 1);
    }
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
