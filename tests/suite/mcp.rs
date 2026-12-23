use app::models::{CardState, User};
use laravel::testing::prelude::*;
use serde_json::Value;

async fn learner() -> laravel::Result<(User, String)> {
    let user = User::factory().create().await?;
    let (_, token) = app::actions::tokens::issue(&user, &app::support::names::Name::new("Claude").unwrap()).await?;

    Ok((user, token))
}

async fn rpc(app: &Application, token: &str, method: &str, params: Value) -> Value {
    let response = app
        .post("/mcp/v1")
        .token(token)
        .json(json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))
        .header("accept", "application/json, text/event-stream")
        .await;

    response.assert_ok();
    response.json()
}

async fn call(app: &Application, token: &str, name: &str, arguments: Value) -> Value {
    let answer = rpc(
        app,
        token,
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    )
    .await;

    assert_eq!(answer["result"]["isError"], false, "{name} failed: {answer}");

    answer["result"]["structuredContent"].clone()
}

#[laravel::test]
async fn requests_without_a_valid_token_are_rejected(app: Application) {
    app.post("/mcp")
        .json(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
        .await
        .assert_unauthorized()
        .assert_header_present("www-authenticate");

    app.post("/mcp")
        .token("lsrs_not-a-real-token")
        .json(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
        .await
        .assert_unauthorized();
}

#[laravel::test]
async fn the_server_initializes_and_lists_its_tools(app: Application) -> laravel::Result<()> {
    let (_, token) = learner().await?;

    let initialized = rpc(
        &app,
        &token,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "test", "version": "1.0" },
        }),
    )
    .await;
    assert_eq!(initialized["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(initialized["result"]["serverInfo"]["name"], "liquidsrs");
    let icons = initialized["result"]["serverInfo"]["icons"].as_array().unwrap();
    let themes: Vec<&str> = icons.iter().map(|icon| icon["theme"].as_str().unwrap()).collect();
    assert_eq!(themes, ["light", "dark"]);
    for icon in icons {
        assert_eq!(icon["mimeType"], "image/svg+xml");
        assert!(icon["src"].as_str().unwrap().starts_with("data:image/svg+xml,%3Csvg"));
    }

    let listed = rpc(&app, &token, "tools/list", json!({})).await;
    let mut names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();

    let create_cards = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "create_cards")
        .unwrap();
    assert_eq!(create_cards["inputSchema"]["required"], json!(["deck", "cards"]));
    assert_eq!(create_cards["annotations"]["readOnlyHint"], false);

    assert_eq!(
        names,
        [
            "create_cards",
            "get_due_cards",
            "get_topics",
            "list_decks",
            "record_reviews",
            "review_decks",
            "revise_decks",
            "revise_topics",
            "search_cards",
            "send_feedback",
            "study_summary",
            "tutor_state",
        ]
    );

    Ok(())
}

#[laravel::test]
async fn every_tool_has_a_title_and_says_whether_it_writes_or_overwrites(app: Application) -> laravel::Result<()> {
    let (_, token) = learner().await?;
    let listed = rpc(&app, &token, "tools/list", json!({})).await;
    let tools = listed["result"]["tools"].as_array().unwrap();
    let mut hints = Vec::new();

    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        let annotations = &tool["annotations"];

        assert!(tool["title"].as_str().is_some_and(|title| !title.is_empty()), "{name}");
        assert_eq!(tool["title"], annotations["title"], "{name}");

        hints.push((
            name,
            annotations["readOnlyHint"].as_bool().unwrap(),
            annotations["destructiveHint"].as_bool().unwrap(),
            annotations["openWorldHint"].as_bool().unwrap(),
        ));
    }
    hints.sort_unstable();

    assert_eq!(
        hints,
        [
            // name, read-only, destructive, open world
            ("create_cards", false, false, false),
            ("get_due_cards", true, false, false),
            ("get_topics", true, false, false),
            ("list_decks", true, false, false),
            ("record_reviews", false, true, false),
            ("review_decks", true, false, false),
            ("revise_decks", false, true, false),
            ("revise_topics", false, true, false),
            ("search_cards", true, false, false),
            ("send_feedback", false, true, true),
            ("study_summary", true, false, false),
            ("tutor_state", false, true, false),
        ]
    );

    Ok(())
}

#[laravel::test]
async fn get_topics_reads_topics_and_saves_nothing(app: Application) -> laravel::Result<()> {
    let (_, token) = learner().await?;
    call(
        &app,
        &token,
        "tutor_state",
        json!({
            "topic": "Rust",
            "areas": ["Programming"],
            "subskills": [{ "name": "Ownership", "level": 2 }, { "name": "Moves", "level": 1, "parent": "Ownership" }],
        }),
    )
    .await;

    let listed = call(&app, &token, "get_topics", json!({})).await;
    assert_eq!(listed["topics"][0]["topic"], "Rust");
    assert_eq!(call(&app, &token, "get_topics", json!({ "topic": " " })).await, listed);

    let map = call(&app, &token, "get_topics", json!({ "topic": "Rust" })).await;
    assert_eq!(map["subskills"].as_array().unwrap().len(), 2);
    assert!(map["related"].is_object());

    let brief = call(&app, &token, "get_topics", json!({ "topic": "Rust", "brief": true })).await;
    assert_eq!(brief["subskills"].as_array().unwrap().len(), 2);
    assert!(brief.get("related").is_none());

    let unknown = call(&app, &token, "get_topics", json!({ "topic": "Go" })).await;
    assert!(unknown["skill_map"].is_null());
    assert_eq!(unknown["other_topics"], json!(["Rust"]));

    let sent = json!({ "topic": "Rust", "notes": "New", "subskills": [{ "name": "Moves", "level": 5 }] });
    assert_eq!(call(&app, &token, "get_topics", sent).await, map);
    assert_eq!(call(&app, &token, "get_topics", json!({ "topic": "Rust" })).await, map);
    assert_eq!(call(&app, &token, "get_topics", json!({})).await, listed);

    Ok(())
}

#[laravel::test]
async fn assistants_set_up_before_get_topics_still_read_with_tutor_state(app: Application) -> laravel::Result<()> {
    let (_, token) = learner().await?;
    call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "Rust", "subskills": [{ "name": "Ownership", "level": 2 }] }),
    )
    .await;

    for arguments in [
        json!({}),
        json!({ "topic": "Rust" }),
        json!({ "topic": "Rust", "brief": true }),
        json!({ "topic": "Go" }),
    ] {
        assert_eq!(
            call(&app, &token, "tutor_state", arguments.clone()).await,
            call(&app, &token, "get_topics", arguments.clone()).await,
            "{arguments}"
        );
    }

    Ok(())
}

#[laravel::test]
async fn notifications_are_accepted_without_an_answer(app: Application) -> laravel::Result<()> {
    let (_, token) = learner().await?;

    app.post("/mcp")
        .token(&token)
        .json(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .header("accept", "application/json, text/event-stream")
        .await
        .assert_status(202);

    Ok(())
}

#[laravel::test]
async fn cards_made_in_chat_can_be_quizzed_and_graded(app: Application) -> laravel::Result<()> {
    let (user, token) = learner().await?;

    let created = call(
        &app,
        &token,
        "create_cards",
        json!({
            "deck": "Biology",
            "cards": [
                { "front": "Powerhouse of the cell?", "back": "The mitochondrion" },
                { "kind": "reverse", "front": "ATP", "back": "Adenosine triphosphate" },
                { "kind": "cloze", "front": "{{c1::DNA}} is transcribed into {{c2::RNA}}." },
            ],
        }),
    )
    .await;
    assert_eq!(created["created"], 5);

    let decks = call(&app, &token, "list_decks", json!({})).await;
    assert_eq!(decks["decks"][0]["name"], "Biology");
    assert_eq!(decks["decks"][0]["cards"], 5);
    assert_eq!(decks["decks"][0]["due"], 0);
    assert_eq!(decks["decks"][0]["new"], 5);

    let due = call(
        &app,
        &token,
        "get_due_cards",
        json!({ "deck": "Biology", "new_cards": 2 }),
    )
    .await;
    let cards = due["cards"].as_array().unwrap();
    assert_eq!(cards.len(), 2);
    assert_eq!(cards[0]["question"], "Powerhouse of the cell?");

    let card_id = cards[0]["id"].as_u64().unwrap();
    let reviewed = call(
        &app,
        &token,
        "record_reviews",
        json!({ "reviews": [{ "card_id": card_id, "grade": "good" }] }),
    )
    .await;
    assert_eq!(reviewed["recorded"][0]["card_id"], card_id);
    assert!(reviewed["recorded"][0]["interval_days"].as_f64().unwrap() > 1.0);

    let state = CardState::first_where(CardState::card_id.eq(card_id)).await?.unwrap();
    assert_eq!(state.reps, 1);
    assert!(state.stability.is_some());
    assert!(state.due_at > laravel::now().timestamp());

    app.assert_database_has(
        "card_history",
        json!({ "card_id": card_id, "user_id": user.id, "grade": 3, "source": "mcp" }),
    )
    .await;

    let decks = call(&app, &token, "list_decks", json!({})).await;
    assert_eq!(decks["decks"][0]["due"], 0);
    assert_eq!(decks["decks"][0]["new"], 4);

    let summary = call(&app, &token, "study_summary", json!({})).await;
    assert_eq!(summary["reviews_today"], 1);
    assert_eq!(summary["streak_days"], 1);
    assert_eq!(summary["total_cards"], 5);

    Ok(())
}

#[laravel::test]
async fn a_cloze_card_hides_only_its_own_deletion(app: Application) -> laravel::Result<()> {
    let (_, token) = learner().await?;

    call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "Biology", "cards": [{ "kind": "cloze", "front": "{{c1::DNA}} makes {{c2::RNA}}." }] }),
    )
    .await;

    let due = call(&app, &token, "get_due_cards", json!({})).await;

    assert_eq!(due["cards"][0]["question"], "[...] makes RNA.");
    assert_eq!(due["cards"][1]["question"], "DNA makes [...].");
    assert_eq!(due["cards"][0]["answer"], "DNA makes RNA.");

    Ok(())
}

#[laravel::test]
async fn a_cloze_note_makes_a_card_for_each_deletion_numbered_from_one(app: Application) -> laravel::Result<()> {
    let (_, token) = learner().await?;

    let created = call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "Biology", "cards": [
            { "kind": "cloze", "front": "{{c0::DNA}} makes {{c1::RNA}}." },
            { "kind": "cloze", "front": "{{c4294967295::DNA}} makes {{c2::RNA}}." },
            { "kind": "cloze", "front": "{{c0::DNA}} makes RNA." },
        ] }),
    )
    .await;
    assert_eq!(created["created"], 3);

    let due = call(&app, &token, "get_due_cards", json!({})).await;

    assert_eq!(due["cards"][0]["question"], "{{c0::DNA}} makes [...].");
    assert_eq!(due["cards"][1]["question"], "{{c4294967295::DNA}} makes [...].");
    assert_eq!(due["cards"][2]["kind"], "basic");
    assert_eq!(due["cards"][2]["question"], "{{c0::DNA}} makes RNA.");

    Ok(())
}

#[laravel::test]
async fn a_forgotten_card_is_due_again_within_the_day(app: Application) -> laravel::Result<()> {
    let (_, token) = learner().await?;

    let created = call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "Biology", "cards": [{ "front": "Q", "back": "A" }] }),
    )
    .await;
    let card_id = created["card_ids"][0].as_u64().unwrap();

    call(
        &app,
        &token,
        "record_reviews",
        json!({ "reviews": [{ "card_id": card_id, "grade": "good" }] }),
    )
    .await;
    assert_eq!(
        call(&app, &token, "get_due_cards", json!({})).await["cards"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    app.travel(30.days());
    assert_eq!(
        call(&app, &token, "get_due_cards", json!({})).await["cards"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    call(
        &app,
        &token,
        "record_reviews",
        json!({ "reviews": [{ "card_id": card_id, "grade": "again" }] }),
    )
    .await;

    let state = CardState::first_where(CardState::card_id.eq(card_id)).await?.unwrap();
    assert_eq!(state.lapses, 1);

    app.travel(1.day());
    assert_eq!(
        call(&app, &token, "get_due_cards", json!({})).await["cards"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    Ok(())
}

#[laravel::test]
async fn nobody_can_grade_or_find_another_users_cards(app: Application) -> laravel::Result<()> {
    let (_, token) = learner().await?;
    let (_, other_token) = learner().await?;

    let created = call(
        &app,
        &other_token,
        "create_cards",
        json!({ "deck": "Secrets", "cards": [{ "front": "Private question", "back": "A" }] }),
    )
    .await;
    let card_id = created["card_ids"][0].as_u64().unwrap();

    let reviewed = call(
        &app,
        &token,
        "record_reviews",
        json!({ "reviews": [{ "card_id": card_id, "grade": "easy" }] }),
    )
    .await;
    assert_eq!(reviewed["recorded"].as_array().unwrap().len(), 0);
    assert_eq!(reviewed["unknown_card_ids"][0], card_id);

    let found = call(&app, &token, "search_cards", json!({ "query": "Private" })).await;
    assert_eq!(found["cards"].as_array().unwrap().len(), 0);

    app.assert_database_empty("card_history").await;

    Ok(())
}

#[laravel::test]
async fn existing_cards_can_be_searched(app: Application) -> laravel::Result<()> {
    let (_, token) = learner().await?;

    call(
        &app,
        &token,
        "create_cards",
        json!({ "deck": "Geography", "cards": [{ "front": "Capital of France?", "back": "Paris" }, { "front": "Capital of Peru?", "back": "Lima" }] }),
    )
    .await;

    let found = call(&app, &token, "search_cards", json!({ "query": "paris" })).await;

    assert_eq!(found["cards"].as_array().unwrap().len(), 1);
    assert_eq!(found["cards"][0]["front"], "Capital of France?");

    Ok(())
}

// TODO: add_public_deck is off in core: one learner has no one to share decks with. Bring it back
// pulling decks from the liquidsrs.com library.
// #[laravel::test]
// async fn a_public_deck_is_copied_once(app: Application) -> laravel::Result<()> {
//     let (user, token) = learner().await?;
//     app.seed(seeders::public_decks).await;
//
//     let added = call(
//         &app,
//         &token,
//         "add_public_deck",
//         json!({ "slug": "mandarin-first-words" }),
//     )
//     .await;
//     assert_eq!(added["cards"], 20);
//
//     let again = call(
//         &app,
//         &token,
//         "add_public_deck",
//         json!({ "slug": "mandarin-first-words" }),
//     )
//     .await;
//     assert_eq!(again["deck"]["id"], added["deck"]["id"]);
//     assert_eq!(Card::query().filter(Card::user_id.eq(user.id)).count().await?, 20);
//
//     let public_deck = PublicDeck::first_where(PublicDeck::slug.eq("mandarin-first-words"))
//         .await?
//         .unwrap();
//     app.assert_database_has("decks", json!({ "user_id": user.id, "public_deck_id": public_deck.id }))
//         .await;
//
//     Ok(())
// }

#[laravel::test]
async fn an_invalid_tool_call_explains_itself(app: Application) -> laravel::Result<()> {
    let (_, token) = learner().await?;

    let answer = rpc(
        &app,
        &token,
        "tools/call",
        json!({ "name": "record_reviews", "arguments": { "reviews": [{ "card_id": 1, "grade": "perfect" }] } }),
    )
    .await;
    assert_eq!(answer["result"]["isError"], true);

    let answer = rpc(
        &app,
        &token,
        "tools/call",
        json!({ "name": "delete_everything", "arguments": {} }),
    )
    .await;
    assert_eq!(answer["error"]["code"], -32602);

    Ok(())
}

#[laravel::test]
async fn a_tutoring_session_resumes_and_turns_misses_into_cards(app: Application) -> laravel::Result<()> {
    let (user, token) = learner().await?;

    let started = call(
        &app,
        &token,
        "tutor_state",
        json!({
            "topic": "SQL joins",
            "subskills": [{ "name": "Inner joins", "level": 3 }, { "name": "Outer joins", "level": 1, "notes": "Confuses left and right" }],
            "cards": [{ "front": "Which rows does a LEFT JOIN keep?", "back": "Every row of the left table" }],
        }),
    )
    .await;
    assert_eq!(started["cards_created"], 1);
    assert_eq!(started["newly_mastered"].as_array().unwrap().len(), 0);
    assert_eq!(started["complete"], false);

    let resumed = call(&app, &token, "tutor_state", json!({ "topic": "SQL joins" })).await;
    assert_eq!(resumed["skill_map"]["subskills"][1]["notes"], "Confuses left and right");

    let advanced = call(
        &app,
        &token,
        "tutor_state",
        json!({ "topic": "SQL joins", "full": true, "subskills": [{ "name": "inner joins", "level": 4 }, { "name": "Outer joins", "level": 4 }] }),
    )
    .await;
    assert_eq!(advanced["newly_mastered"], json!(["Inner joins", "Outer joins"]));
    assert_eq!(advanced["complete"], true);
    assert_eq!(
        advanced["skill_map"]["subskills"][1]["notes"],
        "Confuses left and right"
    );

    let topics = call(&app, &token, "tutor_state", json!({})).await;
    assert_eq!(topics["skill_maps"].as_array().unwrap().len(), 1);

    app.assert_database_has("decks", json!({ "user_id": user.id, "name": "Tutor: SQL joins" }))
        .await;
    app.assert_database_has("cards", json!({ "user_id": user.id, "source": "tutor" }))
        .await;

    Ok(())
}

#[laravel::test]
async fn a_reverse_card_without_a_back_is_refused(app: Application) -> laravel::Result<()> {
    let (_, token) = learner().await?;

    let answer = rpc(
        &app,
        &token,
        "tools/call",
        json!({
            "name": "create_cards",
            "arguments": { "deck": "Words", "cards": [{ "kind": "reverse", "front": "perro", "back": " " }] },
        }),
    )
    .await;

    assert_eq!(answer["result"]["isError"], true);
    assert!(
        answer["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Make it a basic card instead.")
    );

    Ok(())
}

#[laravel::test]
async fn the_skills_are_served_as_prompts(app: Application) -> laravel::Result<()> {
    let (_, token) = learner().await?;

    let listed = rpc(&app, &token, "prompts/list", json!({})).await;
    let names: Vec<&str> = listed["result"]["prompts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|prompt| prompt["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["liquidsrs-tutor", "liquidsrs-deck-review"]);

    let review = rpc(
        &app,
        &token,
        "prompts/get",
        json!({ "name": "liquidsrs-deck-review", "arguments": { "focus": "claude-haiku-5" } }),
    )
    .await;
    let text = review["result"]["messages"][0]["content"]["text"].as_str().unwrap();
    assert!(text.starts_with("# LiquidSRS Deck Review"), "{text}");
    assert!(text.ends_with("focus: claude-haiku-5"), "{text}");

    let tutor = rpc(&app, &token, "prompts/get", json!({ "name": "liquidsrs-tutor" })).await;
    let text = tutor["result"]["messages"][0]["content"]["text"].as_str().unwrap();
    assert!(
        text.contains("Jane Street") && !text.contains("\n---\n\ntopic:"),
        "the notice stays with the skill"
    );

    let unknown = rpc(&app, &token, "prompts/get", json!({ "name": "nothing" })).await;
    assert!(unknown["error"].is_object());

    Ok(())
}
