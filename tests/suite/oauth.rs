//! Assistants signing in with OAuth: registering, the approval page with a terminal code, trading
//! the code with PKCE, and refresh tokens that rotate. A model-based test plays random refreshes,
//! fresh and stale, against a model of which tokens should still work.

#![cfg(feature = "oauth")]

use app::actions::login_codes;
use app::actions::oauth::base64url;
use app::models::User;
use app::support::database_scope;
use laravel::testing::prelude::*;
use proptest::prelude::*;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::common::samples;

const REDIRECT: &str = "https://assistant.example/callback";
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";

fn challenge(verifier: &str) -> String {
    base64url(&Sha256::digest(verifier))
}

async fn register(app: &Application) -> String {
    let response = app
        .post("/oauth/register")
        .json(json!({ "client_name": "Claude", "redirect_uris": [REDIRECT] }))
        .await;

    response.assert_status(201);
    response.json()["client_id"].as_str().unwrap().to_owned()
}

fn authorize_query(client_id: &str, verifier: &str) -> String {
    format!(
        "/oauth/authorize?response_type=code&client_id={client_id}&redirect_uri={REDIRECT}&code_challenge={}&code_challenge_method=S256&state=xyz",
        challenge(verifier)
    )
}

fn approval(client_id: &str, verifier: &str, email: &str, code: &str, decision: &str) -> Vec<(&'static str, String)> {
    vec![
        ("response_type", "code".to_owned()),
        ("client_id", client_id.to_owned()),
        ("redirect_uri", REDIRECT.to_owned()),
        ("code_challenge", challenge(verifier)),
        ("code_challenge_method", "S256".to_owned()),
        ("state", "xyz".to_owned()),
        ("email", email.to_owned()),
        ("code", code.to_owned()),
        ("decision", decision.to_owned()),
    ]
}

async fn login_code(user: &User) -> String {
    database_scope::within(Some(user), async || login_codes::create(user).await)
        .await
        .unwrap()
}

/// The query parameter `name` of a redirect's location.
fn parameter(location: &str, name: &str) -> Option<String> {
    let query = location.split_once('?')?.1;

    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then(|| value.replace("%20", " "))
    })
}

/// Where the link on the page for a request the server can't take leads. Nothing redirects
/// before the learner has pressed something.
async fn way_back(app: &Application, path: String) -> String {
    let page = app.get(path).await;

    page.assert_status(400).assert_see("Go back to assistant.example");
    assert_eq!(page.header("location"), None);

    let text = page.text();
    let link = text.split("href=\"").nth(1).unwrap_or_default();

    link.split('"').next().unwrap_or_default().replace("&amp;", "&")
}

async fn approve(app: &Application, client_id: &str, user: &User) -> String {
    let code = login_code(user).await;
    let response = app
        .post("/oauth/authorize")
        .header("sec-fetch-site", "same-origin")
        .form(approval(client_id, VERIFIER, &user.email, &code, "approve"))
        .await;

    response.assert_redirect();
    let location = response.header("location").unwrap().to_owned();
    assert!(location.starts_with(REDIRECT), "{location}");
    assert_eq!(parameter(&location, "state").as_deref(), Some("xyz"));

    parameter(&location, "code").unwrap()
}

async fn token(app: &Application, form: Vec<(&'static str, String)>) -> (u16, Value) {
    let response = app.post("/oauth/token").form(form).await;
    let status = response.status().as_u16();

    (status, response.json())
}

fn code_grant(client_id: &str, code: &str, verifier: &str) -> Vec<(&'static str, String)> {
    vec![
        ("grant_type", "authorization_code".to_owned()),
        ("client_id", client_id.to_owned()),
        ("code", code.to_owned()),
        ("redirect_uri", REDIRECT.to_owned()),
        ("code_verifier", verifier.to_owned()),
    ]
}

fn refresh_grant(client_id: &str, refresh_token: &str) -> Vec<(&'static str, String)> {
    vec![
        ("grant_type", "refresh_token".to_owned()),
        ("client_id", client_id.to_owned()),
        ("refresh_token", refresh_token.to_owned()),
    ]
}

async fn works(app: &Application, access_token: &str) -> bool {
    let response = app
        .post("/mcp/v1")
        .token(access_token)
        .json(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
        .header("accept", "application/json, text/event-stream")
        .await;

    response.status().as_u16() == 200
}

#[laravel::test]
async fn the_server_describes_its_authorization_server(app: Application) {
    let resource = app.get("/.well-known/oauth-protected-resource").await;
    resource.assert_ok();
    let issuer = resource.json()["authorization_servers"][0].as_str().unwrap().to_owned();

    let metadata = app.get("/.well-known/oauth-authorization-server").await;
    metadata.assert_ok();
    let metadata = metadata.json();
    assert_eq!(metadata["issuer"], issuer.as_str());
    assert_eq!(metadata["code_challenge_methods_supported"], json!(["S256"]));
    assert!(
        metadata["registration_endpoint"]
            .as_str()
            .unwrap()
            .ends_with("/oauth/register")
    );
}

#[laravel::test]
async fn registration_takes_only_safe_redirect_uris(app: Application) {
    for uris in [
        json!([]),
        json!(["http://evil.example/cb"]),
        json!(["https://a.example/cb#x"]),
        json!(["myapp://cb"]),
    ] {
        let response = app
            .post("/oauth/register")
            .json(json!({ "client_name": "X", "redirect_uris": uris }))
            .await;

        response.assert_status(400);
        assert!(
            response.json()["error"].as_str().unwrap().starts_with("invalid_"),
            "{uris}"
        );
    }

    let local = app
        .post("/oauth/register")
        .json(json!({ "redirect_uris": ["http://localhost:6274/oauth/callback"] }))
        .await;
    local.assert_status(201);
    assert_eq!(local.json()["token_endpoint_auth_method"], "none");
}

#[laravel::test]
async fn the_approval_page_shows_the_assistant_or_why_it_cant(app: Application) {
    let client_id = register(&app).await;

    let page = app.get(authorize_query(&client_id, VERIFIER)).await;
    page.assert_ok()
        .assert_see("Connect Claude?")
        .assert_see("assistant.example")
        .assert_see("login:code")
        .assert_see(&format!(r#"name="client_id" value="{client_id}""#))
        .assert_see(r#"name="state" value="xyz""#)
        .assert_see("<body><!--email_off-->")
        .assert_see("<!--/email_off--></body>")
        .assert_header_contains(
            "content-security-policy",
            "form-action 'self' https: https://assistant.example;",
        );

    app.get(authorize_query("4b4e2a3c-0000-7000-8000-000000000000", VERIFIER))
        .await
        .assert_status(400);
    app.get(authorize_query(&client_id, VERIFIER).replace("assistant.example", "evil.example"))
        .await
        .assert_status(400);

    let no_pkce = way_back(
        &app,
        authorize_query(&client_id, VERIFIER).replace("&code_challenge_method=S256", "&code_challenge_method=plain"),
    )
    .await;
    assert!(no_pkce.starts_with(REDIRECT), "{no_pkce}");
    assert_eq!(parameter(&no_pkce, "error").as_deref(), Some("invalid_request"));
    assert_eq!(parameter(&no_pkce, "state").as_deref(), Some("xyz"));

    let elsewhere = way_back(
        &app,
        format!(
            "{}&resource=https://other.example/mcp",
            authorize_query(&client_id, VERIFIER)
        ),
    )
    .await;
    assert_eq!(parameter(&elsewhere, "error").as_deref(), Some("invalid_target"));
}

#[laravel::test]
async fn a_wrong_code_counts_and_five_end_it(app: Application) {
    let client_id = register(&app).await;
    let user = User::factory().create().await.unwrap();
    let code = login_code(&user).await;

    for _ in 0..5 {
        let response = app
            .post("/oauth/authorize")
            .header("sec-fetch-site", "same-origin")
            .form(approval(&client_id, VERIFIER, &user.email, "WRONG123", "approve"))
            .await;
        response.assert_ok().assert_see("don&#39;t match");
    }

    let after = app
        .post("/oauth/authorize")
        .header("sec-fetch-site", "same-origin")
        .form(approval(&client_id, VERIFIER, &user.email, &code, "approve"))
        .await;
    after.assert_ok().assert_see("don&#39;t match");

    let nobody = app
        .post("/oauth/authorize")
        .header("sec-fetch-site", "same-origin")
        .form(approval(&client_id, VERIFIER, "nobody@example.com", &code, "approve"))
        .await;
    nobody.assert_ok().assert_see("don&#39;t match");

    let denied = app
        .post("/oauth/authorize")
        .header("sec-fetch-site", "same-origin")
        .form(approval(&client_id, VERIFIER, "", "", "deny"))
        .await;
    assert_eq!(
        parameter(denied.header("location").unwrap(), "error").as_deref(),
        Some("access_denied")
    );
}

#[laravel::test]
async fn a_code_trades_once_with_its_verifier_for_tokens_that_reach_mcp(app: Application) {
    let client_id = register(&app).await;
    let user = User::factory().create().await.unwrap();

    let code = approve(&app, &client_id, &user).await;
    let (status, body) = token(
        &app,
        code_grant(&client_id, &code, "wrong-verifier-wrong-verifier-wrong-verifier"),
    )
    .await;
    assert_eq!((status, body["error"].as_str()), (400, Some("invalid_grant")));
    let (status, _) = token(&app, code_grant(&client_id, &code, VERIFIER)).await;
    assert_eq!(status, 400, "a code that failed once is used up");

    let code = approve(&app, &client_id, &user).await;
    let (status, body) = token(&app, code_grant(&client_id, &code, VERIFIER)).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["token_type"], "Bearer");
    let access_token = body["access_token"].as_str().unwrap();
    assert!(works(&app, access_token).await);

    let (status, body) = token(&app, code_grant(&client_id, &code, VERIFIER)).await;
    assert_eq!((status, body["error"].as_str()), (400, Some("invalid_grant")));

    let code = approve(&app, &client_id, &user).await;
    let other_client = register(&app).await;
    let (status, _) = token(&app, code_grant(&other_client, &code, VERIFIER)).await;
    assert_eq!(status, 400);

    let code = approve(&app, &client_id, &user).await;
    app.travel(6.minutes());
    let (status, body) = token(&app, code_grant(&client_id, &code, VERIFIER)).await;
    assert_eq!((status, body["error"].as_str()), (400, Some("invalid_grant")));
}

#[derive(Clone, Debug)]
enum Step {
    /// Refresh with the newest refresh token.
    Refresh,
    /// Refresh with one that was already used, counting back from the one used last.
    Replay(usize),
    /// Sign in again, which adds a second grant beside the first.
    SignInAgain,
}

/// Each refresh gives a new access token and ends the old one. Presenting a used refresh token
/// ends every token of that client for the learner, until they sign in again.
#[laravel::test]
async fn refresh_tokens_rotate_and_a_replay_ends_the_grant(app: Application) {
    let steps = prop::collection::vec(
        prop_oneof![4 => Just(Step::Refresh), 1 => (1usize..3).prop_map(Step::Replay), 1 => Just(Step::SignInAgain)],
        1..8,
    );

    for (case, steps) in samples(steps).enumerate() {
        // Each case gets fresh rate limit windows.
        app.travel_back();
        app.travel((100 * case as i64).minutes());
        let client_id = register(&app).await;
        let user = User::factory().create().await.unwrap();
        let code = approve(&app, &client_id, &user).await;
        let (_, body) = token(&app, code_grant(&client_id, &code, VERIFIER)).await;

        // The model: every access token issued and whether it should work, and every refresh token.
        let mut access: Vec<(String, bool)> = vec![(body["access_token"].as_str().unwrap().to_owned(), true)];
        let mut refresh: Vec<String> = vec![body["refresh_token"].as_str().unwrap().to_owned()];
        let mut used: Vec<String> = Vec::new();
        // Refresh tokens used before the grant was ended are gone with it: replaying one is refused,
        // and ends nothing a later sign-in started.
        let mut forgotten = 0;
        let mut revoked = false;

        for step in &steps {
            match step {
                Step::Refresh => {
                    let (status, body) = token(&app, refresh_grant(&client_id, refresh.last().unwrap())).await;
                    if revoked {
                        assert_eq!(status, 400, "{steps:?}");
                        continue;
                    }
                    assert_eq!(status, 200, "{steps:?}: {body}");
                    used.push(refresh.last().unwrap().clone());
                    if let Some(last) = access.last_mut() {
                        last.1 = false;
                    }
                    access.push((body["access_token"].as_str().unwrap().to_owned(), true));
                    refresh.push(body["refresh_token"].as_str().unwrap().to_owned());
                }
                Step::Replay(back) => {
                    let Some(index) = used.len().checked_sub(*back) else {
                        continue;
                    };
                    let (status, _) = token(&app, refresh_grant(&client_id, &used[index])).await;
                    assert_eq!(status, 400, "{steps:?}");
                    if index >= forgotten {
                        for token in &mut access {
                            token.1 = false;
                        }
                        forgotten = used.len();
                        revoked = true;
                    }
                }
                Step::SignInAgain => {
                    let code = approve(&app, &client_id, &user).await;
                    let (status, body) = token(&app, code_grant(&client_id, &code, VERIFIER)).await;
                    assert_eq!(status, 200, "{body}");
                    access.push((body["access_token"].as_str().unwrap().to_owned(), true));
                    refresh.push(body["refresh_token"].as_str().unwrap().to_owned());
                    revoked = false;
                }
            }

            for (token, expected) in &access {
                assert_eq!(works(&app, token).await, *expected, "{steps:?}");
            }
            app.travel(1.minute());
        }
    }
}

/// A login code is eight letters from the code alphabet, may be typed in lower case with spaces
/// and a dash, and works only for its own learner and only for ten minutes.
#[laravel::test]
async fn a_login_code_is_typed_loosely_but_only_by_its_learner(app: Application) {
    let ada = User::factory().create().await.unwrap();
    let grace = User::factory().create().await.unwrap();

    for _ in 0..20 {
        let code = login_code(&ada).await;
        assert_eq!(code.chars().count(), 8, "{code}");
        assert!(
            code.chars()
                .all(|letter| "ABCDEFGHJKMNPQRSTVWXYZ23456789".contains(letter)),
            "{code}"
        );
    }

    let code = login_code(&grace).await;
    let redeem = |user: &User, typed: String| {
        let user = user.clone();
        async move {
            database_scope::within(Some(&user), async || login_codes::redeem(&user, &typed).await)
                .await
                .unwrap()
        }
    };
    assert!(!redeem(&ada, code.clone()).await);

    let stranger = User::factory().create().await.unwrap();
    assert!(!redeem(&stranger, code.clone()).await);

    let loose = format!(" {}-{} ", code[..4].to_lowercase(), code[4..].to_lowercase());
    assert!(redeem(&grace, loose).await);

    let late = login_code(&ada).await;
    app.travel(11.minutes());
    assert!(!redeem(&ada, late).await);
}

#[laravel::test]
async fn the_login_code_command_takes_only_email_addresses(app: Application) {
    app.command("login:code not-an-address").await.assert_exit_code(1);

    let result = app.command("login:code Ada@Example.com").await;
    result.assert_successful();
    assert_eq!(result.output().lines().next().unwrap().trim().chars().count(), 8);
}

/// Each limit on a registration or an authorization request, at its edge.
#[laravel::test]
async fn requests_may_go_up_to_each_limit_and_no_further(app: Application) {
    use app::actions::oauth::{LONGEST_REDIRECT_URI, LONGEST_STATE, MOST_REDIRECT_URIS, is_allowed_redirect};

    let uri = |length: usize| format!("{REDIRECT}?{}", "q".repeat(length - REDIRECT.len() - 1));
    assert!(is_allowed_redirect(&uri(LONGEST_REDIRECT_URI)));
    assert!(!is_allowed_redirect(&uri(LONGEST_REDIRECT_URI + 1)));

    let uris = |count: usize| (0..count).map(|n| format!("{REDIRECT}/{n}")).collect::<Vec<_>>();
    app.post("/oauth/register")
        .json(json!({ "client_name": "Claude", "redirect_uris": uris(MOST_REDIRECT_URIS) }))
        .await
        .assert_status(201);
    let refused = app
        .post("/oauth/register")
        .json(json!({ "client_name": "Claude", "redirect_uris": uris(MOST_REDIRECT_URIS + 1) }))
        .await;
    refused.assert_status(400);
    assert_eq!(refused.json()["error"], "invalid_redirect_uri");

    let named = app
        .post("/oauth/register")
        .json(json!({ "client_name": "n".repeat(200), "redirect_uris": [REDIRECT] }))
        .await;
    named.assert_status(400);
    assert_eq!(named.json()["error"], "invalid_client_metadata");

    let client_id = register(&app).await;
    let with_state = |length: usize| {
        authorize_query(&client_id, VERIFIER).replace("state=xyz", &format!("state={}", "s".repeat(length)))
    };
    app.get(with_state(LONGEST_STATE)).await.assert_ok();
    let location = way_back(&app, with_state(LONGEST_STATE + 1)).await;
    assert_eq!(parameter(&location, "error").as_deref(), Some("invalid_request"));
}

/// The code challenge is exactly 43 base64url letters, and the verifier is 43 to 128 of its own
/// letters, even when a wrong one hashes to the challenge.
#[laravel::test]
async fn challenges_and_verifiers_have_their_shape(app: Application) {
    let client_id = register(&app).await;
    let user = User::factory().create().await.unwrap();
    let query_with = |challenge: &str| {
        authorize_query(&client_id, VERIFIER).replace(
            &format!("code_challenge={}", self::challenge(VERIFIER)),
            &format!("code_challenge={challenge}"),
        )
    };

    let underscored = format!("{}_", "a".repeat(42));
    app.get(query_with(&underscored)).await.assert_ok();
    for wrong in ["a".repeat(42), format!("{}+", "a".repeat(42))] {
        let location = way_back(&app, query_with(&wrong)).await;
        assert_eq!(
            parameter(&location, "error").as_deref(),
            Some("invalid_request"),
            "{wrong}"
        );
    }

    for verifier in ["v".repeat(42), format!("{}+", "v".repeat(42))] {
        let code = login_code(&user).await;
        let mut form = approval(&client_id, &verifier, &user.email, &code, "approve");
        form.retain(|(key, _)| *key != "code_challenge");
        form.push(("code_challenge", challenge(&verifier)));
        let response = app
            .post("/oauth/authorize")
            .header("sec-fetch-site", "same-origin")
            .form(form)
            .await;
        let location = response.header("location").unwrap_or_default().to_owned();
        let Some(granted) = parameter(&location, "code") else {
            continue;
        };
        let (status, body) = token(&app, code_grant(&client_id, &granted, &verifier)).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (400, Some("invalid_grant")),
            "{verifier}"
        );
    }
}

/// A token may name this MCP server by any address it answers at, and nothing else.
#[laravel::test]
async fn a_token_is_only_for_this_mcp_server(app: Application) {
    let client_id = register(&app).await;
    let user = User::factory().create().await.unwrap();
    let base = app::support::agents::base_url();

    for resource in [
        format!("{base}/mcp/v1"),
        format!("{base}/mcp/v1/"),
        format!("{base}/mcp"),
        base.clone(),
    ] {
        let query = format!("{}&resource={resource}", authorize_query(&client_id, VERIFIER));
        app.get(&query).await.assert_ok();

        let code = approve(&app, &client_id, &user).await;
        let mut form = code_grant(&client_id, &code, VERIFIER);
        form.push(("resource", resource.clone()));
        let (status, body) = token(&app, form).await;
        assert_eq!(status, 200, "{resource}: {body}");
        app.travel(1.minute());
    }

    let location = way_back(
        &app,
        format!(
            "{}&resource=https://elsewhere.example/mcp",
            authorize_query(&client_id, VERIFIER)
        ),
    )
    .await;
    assert_eq!(parameter(&location, "error").as_deref(), Some("invalid_target"));

    let code = approve(&app, &client_id, &user).await;
    let mut form = code_grant(&client_id, &code, VERIFIER);
    form.push(("resource", "https://elsewhere.example/mcp".to_owned()));
    let (status, body) = token(&app, form).await;
    assert_eq!((status, body["error"].as_str()), (400, Some("invalid_target")));
}

/// A code works until the moment it expires.
#[laravel::test]
async fn a_code_works_until_it_expires(app: Application) {
    let client_id = register(&app).await;
    let user = User::factory().create().await.unwrap();

    app.freeze_second();
    let code = approve(&app, &client_id, &user).await;
    app.travel(5.minutes());
    let (status, body) = token(&app, code_grant(&client_id, &code, VERIFIER)).await;
    assert_eq!(status, 200, "{body}");
}

/// A replayed refresh token ends only that learner's grant to that client.
#[laravel::test]
async fn a_replay_ends_only_that_learners_grant_to_that_client(app: Application) {
    let first = register(&app).await;
    let second = register(&app).await;
    let ada = User::factory().create().await.unwrap();
    let grace = User::factory().create().await.unwrap();
    let grant = async |client_id: &str, user: &User| {
        let code = approve(&app, client_id, user).await;
        token(&app, code_grant(client_id, &code, VERIFIER)).await.1
    };

    let ada_first = grant(&first, &ada).await;
    let ada_second = grant(&second, &ada).await;
    let grace_first = grant(&first, &grace).await;
    let (_, ada_token) = crate::common::learner().await;

    let refresh = ada_first["refresh_token"].as_str().unwrap();
    token(&app, refresh_grant(&first, refresh)).await;
    let (status, _) = token(&app, refresh_grant(&first, refresh)).await;
    assert_eq!(status, 400);

    assert!(works(&app, ada_second["access_token"].as_str().unwrap()).await);
    assert!(works(&app, grace_first["access_token"].as_str().unwrap()).await);
    assert!(works(&app, &ada_token).await);
    for (client_id, body) in [(&second, &ada_second), (&first, &grace_first)] {
        let (status, _) = token(&app, refresh_grant(client_id, body["refresh_token"].as_str().unwrap())).await;
        assert_eq!(status, 200);
    }
}

/// The approval page shows the assistant's name as text.
#[laravel::test]
async fn the_approval_page_escapes_the_assistants_name(app: Application) {
    let response = app
        .post("/oauth/register")
        .json(json!({ "client_name": r#"<b>"Tom" & 'Jerry'</b>"#, "redirect_uris": [REDIRECT] }))
        .await;
    let client_id = response.json()["client_id"].as_str().unwrap().to_owned();

    let page = app.get(authorize_query(&client_id, VERIFIER)).await;
    page.assert_ok();
    let html = page.text();
    assert!(
        html.contains("&lt;b&gt;&quot;Tom&quot; &amp; &#39;Jerry&#39;&lt;/b&gt;"),
        "{html}"
    );
    assert!(!html.contains("<b>\"Tom\""));
}

/// A token an assistant got by signing in reaches the MCP server and not the learner's archive,
/// which takes a token the learner made themselves.
#[laravel::test]
async fn an_assistants_token_doesnt_reach_the_archive(app: Application) {
    let client_id = register(&app).await;
    let (user, own) = crate::common::learner().await;
    let code = approve(&app, &client_id, &user).await;
    let (_, body) = token(&app, code_grant(&client_id, &code, VERIFIER)).await;
    let assistants = body["access_token"].as_str().unwrap();
    let archive = json!({ "liquidsrs_archive": 1, "decks": [{ "uid": laravel::str::uuid(), "name": "Spanish" }] });

    assert!(works(&app, assistants).await);
    let read = app.get("/api/v1/archive").token(assistants).await;
    read.assert_status(403);
    assert_eq!(read.json()["error"], "forbidden");
    app.post("/api/v1/archive")
        .token(assistants)
        .json(archive.clone())
        .await
        .assert_status(403);
    app.post("/api/v1/archive")
        .token(assistants)
        .body("{ not an archive")
        .header("content-type", "application/json")
        .await
        .assert_status(403);
    assert_eq!(
        app::models::Deck::query()
            .filter(app::models::Deck::user_id.eq(user.id))
            .count()
            .await
            .unwrap(),
        0
    );

    app.get("/api/v1/archive").token(&own).await.assert_ok();
    let sent = app.post("/api/v1/archive").token(&own).json(archive).await;
    sent.assert_ok();
    assert_eq!(sent.json()["decks"], 1);
}

/// Who sends a request to the archive.
#[derive(Clone, Copy, Debug)]
enum Sender {
    Nobody,
    Stranger,
    Assistant,
    Learner,
}

/// Random requests to the archive from each kind of sender, with an archive or with anything
/// else, against a model of which ones are answered how and which decks they add.
#[laravel::test]
async fn the_archive_answers_each_sender_as_the_model_says(app: Application) {
    let client_id = register(&app).await;
    let (user, own) = crate::common::learner().await;
    let code = approve(&app, &client_id, &user).await;
    let (_, body) = token(&app, code_grant(&client_id, &code, VERIFIER)).await;
    let assistants = body["access_token"].as_str().unwrap().to_owned();
    let senders = prop_oneof![
        Just(Sender::Nobody),
        Just(Sender::Stranger),
        Just(Sender::Assistant),
        Just(Sender::Learner)
    ];
    let steps = proptest::collection::vec((senders, any::<bool>(), "[ -~]{0,60}"), 1..12);
    let mut decks = 0;

    for (case, steps) in samples(steps).enumerate() {
        for (step, (sender, an_archive, junk)) in steps.into_iter().enumerate() {
            app.travel(1.minute());
            let body = if an_archive {
                json!({ "liquidsrs_archive": 1, "decks": [{ "uid": laravel::str::uuid(), "name": format!("Deck {case} {step}") }] })
                    .to_string()
            } else {
                format!("<{junk}")
            };
            let mut request = app
                .post("/api/v1/archive")
                .body(body)
                .header("content-type", "application/json");
            request = match sender {
                Sender::Nobody => request,
                Sender::Stranger => request.token("not a token"),
                Sender::Assistant => request.token(&assistants),
                Sender::Learner => request.token(&own),
            };
            let status = request.await.status().as_u16();

            let expected: &[u16] = match (sender, an_archive) {
                (Sender::Nobody | Sender::Stranger, _) => &[401],
                (Sender::Assistant, _) => &[403],
                (Sender::Learner, true) => &[200],
                (Sender::Learner, false) => &[400, 422],
            };
            assert!(expected.contains(&status), "{sender:?} {an_archive} got {status}");
            if matches!(sender, Sender::Learner) && an_archive {
                decks += 1;
            }
        }

        assert_eq!(
            app::models::Deck::query()
                .filter(app::models::Deck::user_id.eq(user.id))
                .count()
                .await
                .unwrap(),
            decks
        );
    }
}

async fn registered(client_id: &str) -> bool {
    let id = laravel::str::Uuid::parse_str(client_id).unwrap();

    app::models::OAuthClient::find(id).await.unwrap().is_some()
}

/// A client nobody approved is forgotten a day after it registered, when the next one registers.
/// One a learner approved, or is approving, stays.
#[laravel::test]
async fn clients_nobody_approved_are_forgotten_after_a_day(app: Application) {
    app.freeze_second();
    let unused = register(&app).await;
    let approved = register(&app).await;
    let waiting = register(&app).await;
    let user = User::factory().create().await.unwrap();
    let code = approve(&app, &approved, &user).await;
    let (status, _) = token(&app, code_grant(&approved, &code, VERIFIER)).await;
    assert_eq!(status, 200);

    app.travel(24.hours());
    register(&app).await;
    assert!(registered(&unused).await, "a day hasn't passed yet");

    app.travel(1.second());
    // Its code is still good, so the assistant may yet come for its tokens.
    approve(&app, &waiting, &user).await;
    let latest = register(&app).await;

    assert!(!registered(&unused).await);
    assert!(registered(&approved).await);
    assert!(registered(&waiting).await);
    assert!(registered(&latest).await);

    app.travel(6.minutes());
    register(&app).await;
    assert!(!registered(&waiting).await, "its code expired unused");
    assert!(registered(&approved).await);
}

/// Approving again removes the learner's codes that expired unused, and a refresh removes the
/// used refresh tokens of thirty days ago.
#[laravel::test]
async fn expired_codes_and_old_refresh_tokens_are_removed(app: Application) {
    app.freeze_second();
    use app::models::{OAuthCode, OAuthRefreshToken};

    let client_id = register(&app).await;
    let user = User::factory().create().await.unwrap();
    let codes = async || {
        OAuthCode::query()
            .filter(OAuthCode::user_id.eq(user.id))
            .count()
            .await
            .unwrap()
    };
    let refresh_tokens = async || {
        OAuthRefreshToken::query()
            .filter(OAuthRefreshToken::user_id.eq(user.id))
            .count()
            .await
            .unwrap()
    };

    approve(&app, &client_id, &user).await;
    app.travel(5.minutes());
    approve(&app, &client_id, &user).await;
    assert_eq!(codes().await, 2, "a code is good for five minutes");
    app.travel(1.second());
    let code = approve(&app, &client_id, &user).await;
    assert_eq!(codes().await, 2, "the first expired");

    let (_, body) = token(&app, code_grant(&client_id, &code, VERIFIER)).await;
    let first = body["refresh_token"].as_str().unwrap().to_owned();
    let (_, body) = token(&app, refresh_grant(&client_id, &first)).await;
    let second = body["refresh_token"].as_str().unwrap().to_owned();
    assert_eq!(refresh_tokens().await, 2);

    app.travel(30.days());
    let (status, body) = token(&app, refresh_grant(&client_id, &second)).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(refresh_tokens().await, 3, "thirty days to the second are remembered");

    app.travel(1.second());
    let third = body["refresh_token"].as_str().unwrap().to_owned();
    let (status, body) = token(&app, refresh_grant(&client_id, &third)).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        refresh_tokens().await,
        3,
        "the first is gone, the second isn't thirty days used"
    );
    assert!(works(&app, body["access_token"].as_str().unwrap()).await);
}

/// An app built on the core that signs learners in on its own pages: a signed-in learner sees
/// who they are and connects with one click, without a terminal code.
#[laravel::test]
async fn a_signed_in_learner_connects_without_a_code(app: Application) {
    let client_id = register(&app).await;
    let user = User::factory().create().await.unwrap();

    let page = app.get(authorize_query(&client_id, VERIFIER)).acting_as(&user).await;
    page.assert_ok()
        .assert_see("Connect Claude?")
        .assert_see(&user.email)
        .assert_see(r#"name="_token""#)
        .assert_see(&format!(r#"name="client_id" value="{client_id}""#))
        .assert_see(r#"name="state" value="xyz""#)
        .assert_dont_see("Sign-in code");

    let response = app
        .post("/oauth/authorize")
        .acting_as(&user)
        .header("sec-fetch-site", "same-origin")
        .form(approval(&client_id, VERIFIER, "", "", "approve"))
        .await;
    response.assert_redirect();
    let code = parameter(response.header("location").unwrap(), "code").unwrap();

    let (status, tokens) = token(&app, code_grant(&client_id, &code, VERIFIER)).await;
    assert_eq!(status, 200, "{tokens}");
    assert!(works(&app, tokens["access_token"].as_str().unwrap()).await);
    let owner = database_scope::within(Some(&user), async || {
        app::models::ApiToken::query()
            .filter(app::models::ApiToken::user_id.eq(user.id))
            .count()
            .await
    })
    .await
    .unwrap();
    assert_eq!(owner, 1);
}

#[laravel::test]
async fn a_signed_in_learner_can_say_no(app: Application) {
    let client_id = register(&app).await;
    let user = User::factory().create().await.unwrap();

    let denied = app
        .post("/oauth/authorize")
        .acting_as(&user)
        .header("sec-fetch-site", "same-origin")
        .form(approval(&client_id, VERIFIER, "", "", "deny"))
        .await;

    assert_eq!(
        parameter(denied.header("location").unwrap(), "error").as_deref(),
        Some("access_denied")
    );
}

/// A form on another site can't connect an assistant for a learner who is signed in here.
#[laravel::test]
async fn another_site_cant_approve_for_a_signed_in_learner(app: Application) {
    let client_id = register(&app).await;
    let user = User::factory().create().await.unwrap();

    let response = app
        .post("/oauth/authorize")
        .acting_as(&user)
        .header("sec-fetch-site", "cross-site")
        .form(approval(&client_id, VERIFIER, "", "", "approve"))
        .await;

    assert!(response.header("location").is_none_or(|to| !to.starts_with(REDIRECT)));
    assert!(response.status().is_client_error(), "{}", response.status());
}

async fn keeping(user: &User) -> app::actions::tutor::AnswerKeeping {
    database_scope::within(Some(user), async || app::actions::tutor::answer_keeping(user).await)
        .await
        .unwrap()
}

async fn connect(app: &Application, client_id: &str, user: &User, keep_answers: Option<&str>) {
    let mut form = approval(client_id, VERIFIER, "", "", "approve");
    if let Some(choice) = keep_answers {
        form.push(("keep_answers", choice.to_owned()));
    }

    app.post("/oauth/authorize")
        .acting_as(user)
        .header("sec-fetch-site", "same-origin")
        .form(form)
        .await
        .assert_redirect();
}

/// Connecting is where a learner first meets their assistant, so the page asks there whether
/// their answers are kept, until they have chosen.
#[laravel::test]
async fn a_signed_in_learner_chooses_about_their_answers_while_connecting(app: Application) {
    use app::actions::tutor::AnswerKeeping;

    let client_id = register(&app).await;
    let user = User::factory().create().await.unwrap();
    let page = || app.get(authorize_query(&client_id, VERIFIER)).acting_as(&user);

    page()
        .await
        .assert_ok()
        .assert_see("Keep what you answer?")
        .assert_see(r#"name="keep_answers" value="yes""#)
        .assert_see(r#"name="keep_answers" value="no""#)
        .assert_dont_see("checked");

    connect(&app, &client_id, &user, None).await;
    assert_eq!(keeping(&user).await, AnswerKeeping::Ask, "connecting without choosing");
    connect(&app, &client_id, &user, Some("maybe")).await;
    assert_eq!(
        keeping(&user).await,
        AnswerKeeping::Ask,
        "a value the page doesn't send"
    );

    connect(&app, &client_id, &user, Some("yes")).await;
    assert_eq!(keeping(&user).await, AnswerKeeping::On);
    page().await.assert_ok().assert_dont_see("keep_answers");

    // The page asked once. What a later form sends doesn't change the choice.
    connect(&app, &client_id, &user, Some("no")).await;
    assert_eq!(keeping(&user).await, AnswerKeeping::On);

    let other = User::factory().create().await.unwrap();
    connect(&app, &client_id, &other, Some("no")).await;
    assert_eq!(keeping(&other).await, AnswerKeeping::Off);
    assert_eq!(keeping(&user).await, AnswerKeeping::On);
}

/// Saying no to the assistant leaves the choice about answers unmade.
#[laravel::test]
async fn cancelling_keeps_no_choice_about_answers(app: Application) {
    let client_id = register(&app).await;
    let user = User::factory().create().await.unwrap();
    let mut form = approval(&client_id, VERIFIER, "", "", "deny");
    form.push(("keep_answers", "yes".to_owned()));

    app.post("/oauth/authorize")
        .acting_as(&user)
        .header("sec-fetch-site", "same-origin")
        .form(form)
        .await
        .assert_redirect();

    assert_eq!(keeping(&user).await, app::actions::tutor::AnswerKeeping::Ask);
}
