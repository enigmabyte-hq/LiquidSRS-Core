//! Feedback sent from the assistant or the study view: the learner is asked once whether it may go
//! to the LiquidSRS team, their answer stands from then on, and only shared notes leave the server.

mod common;

use app::models::Feedback;
use laravel::http::{Method, client};
use laravel::model::create;
use laravel::testing::prelude::*;
use proptest::prelude::*;
use serde_json::Value;

use common::{call, learner, refused, samples, try_call};

const TEAM_URL: &str = "https://liquidsrs.com/api/v1/feedback";

#[derive(Clone, Debug)]
struct Case {
    team_reachable: bool,
    answers: Vec<Option<bool>>,
}

fn cases() -> impl Strategy<Value = Case> {
    (
        any::<bool>(),
        prop::collection::vec(prop::option::of(any::<bool>()), 1..8),
    )
        .prop_map(|(team_reachable, answers)| Case {
            team_reachable,
            answers,
        })
}

#[laravel::test]
async fn sharing_follows_the_learners_answer(app: Application) {
    for (index, case) in samples(cases()).enumerate() {
        app.travel_back();
        app.travel((index as i64).days());

        let http = client::fake().with(TEAM_URL, if case.team_reachable { 202 } else { 503 });
        let (user, token) = learner().await;
        let mut last_answer = None;
        let mut saved = 0;
        let mut forwarded = 0;

        for (step, answer) in case.answers.iter().enumerate() {
            let message = format!("Note {step}");
            let mut arguments = json!({ "message": message, "context": { "screen": "card" } });
            if let Some(answer) = answer {
                arguments["share_with_liquidsrs"] = json!(answer);
            }

            let got = call(&app, &token, "send_feedback", arguments).await;
            last_answer = answer.or(last_answer);

            let Some(sharing) = last_answer else {
                assert_eq!(got, json!({ "status": "choose" }), "{case:?}");
                continue;
            };

            saved += 1;
            if sharing {
                forwarded += 1;
            }
            let delivered = sharing && case.team_reachable;

            assert_eq!(got["status"], "saved", "{case:?}");
            assert_eq!(got["shared"], delivered, "{case:?}");
            assert_eq!(
                got["delivered_to"],
                if delivered { "team" } else { "this_server" },
                "{case:?}"
            );
            assert_eq!(
                got["sharing_failed"].as_bool().unwrap_or(false),
                sharing && !case.team_reachable
            );
        }

        let rows = Feedback::query()
            .filter(Feedback::user_id.eq(user.id))
            .count()
            .await
            .unwrap();
        assert_eq!(rows, saved, "{case:?}");
        http.assert_sent_count(forwarded);
    }
}

#[laravel::test]
async fn only_the_note_its_context_and_the_version_are_sent(app: Application) {
    let http = client::fake();
    let (user, token) = learner().await;

    call(
        &app,
        &token,
        "send_feedback",
        json!({ "message": "  The card cut off my answer.  ", "context": { "screen": "card" }, "share_with_liquidsrs": true }),
    )
    .await;

    http.assert_sent(|request| {
        let sent: Value = request.data();
        let mut keys: Vec<&str> = sent.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();

        request.method() == Method::POST
            && request.url() == TEAM_URL
            && keys == ["context", "message", "version"]
            && sent["message"] == "The card cut off my answer."
            && sent["context"] == json!({ "screen": "card" })
            && !request
                .body()
                .windows(user.email.len())
                .any(|part| part == user.email.as_bytes())
    });
}

fn never_sharing() -> Application {
    app::testing::configure().with_env("FEEDBACK_SHARING", "never").create()
}

#[laravel::test(app = never_sharing)]
async fn a_server_that_never_shares_keeps_feedback_without_asking(app: Application) {
    let http = client::fake();
    let (_, token) = learner().await;

    for share in [json!(null), json!(true)] {
        let got = call(
            &app,
            &token,
            "send_feedback",
            json!({ "message": "Hi", "share_with_liquidsrs": share }),
        )
        .await;

        assert_eq!(got["status"], "saved");
        assert_eq!(got["delivered_to"], "this_server");
        assert_eq!(got["shared"], false);
    }

    http.assert_nothing_sent();
}

fn team_server() -> Application {
    app::testing::configure().with_env("FEEDBACK_SHARING", "team").create()
}

#[laravel::test(app = team_server)]
async fn the_teams_own_server_keeps_feedback_as_delivered(app: Application) {
    let http = client::fake();
    let (user, token) = learner().await;

    let got = call(&app, &token, "send_feedback", json!({ "message": "Love it" })).await;

    assert_eq!(got["delivered_to"], "team");
    assert_eq!(got["shared"], true);
    http.assert_nothing_sent();

    let feedback = Feedback::first_where(Feedback::user_id.eq(user.id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(feedback.shared, None);
}

fn own_endpoint() -> Application {
    app::testing::configure()
        .with_env("FEEDBACK_URL", "https://feedback.example.com/in")
        .create()
}

#[laravel::test(app = own_endpoint)]
async fn shared_feedback_goes_to_the_configured_url(app: Application) {
    let http = client::fake();
    let (_, token) = learner().await;

    call(
        &app,
        &token,
        "send_feedback",
        json!({ "message": "Hi", "share_with_liquidsrs": true }),
    )
    .await;

    http.assert_sent(|request| request.url() == "https://feedback.example.com/in");
}

#[laravel::test]
async fn feedback_must_say_something_and_not_too_much(app: Application) {
    let _http = client::fake();
    let (user, token) = learner().await;

    for arguments in [
        json!({ "message": "   ", "share_with_liquidsrs": false }),
        json!({ "message": "x".repeat(4_001), "share_with_liquidsrs": false }),
        json!({ "message": "Hi", "context": { "blob": "x".repeat(2_000) }, "share_with_liquidsrs": false }),
        json!({ "message": "Hi", "context": "not an object", "share_with_liquidsrs": false }),
    ] {
        assert!(refused(&try_call(&app, &token, "send_feedback", arguments).await));
    }

    assert_eq!(
        Feedback::query()
            .filter(Feedback::user_id.eq(user.id))
            .count()
            .await
            .unwrap(),
        0
    );
}

#[laravel::test]
async fn feedback_may_be_as_long_as_its_limits(app: Application) {
    let _http = client::fake();
    let (_, token) = learner().await;
    // `{"blob":""}` is 11 bytes of JSON around the text.
    let context = json!({ "blob": "x".repeat(2_000 - 11) });
    assert_eq!(context.to_string().len(), 2_000);

    for arguments in [
        json!({ "message": "語".repeat(4_000), "share_with_liquidsrs": false }),
        json!({ "message": "Hi", "context": context, "share_with_liquidsrs": false }),
    ] {
        let got = call(&app, &token, "send_feedback", arguments).await;
        assert_eq!(got["status"], "saved", "{got}");
    }
}

/// A note saved without an answer, as on a server that sent everything to the team, doesn't
/// take the place of the learner's last answer.
#[laravel::test]
async fn the_last_answer_is_the_last_note_that_has_one(app: Application) {
    let http = client::fake();
    let (user, token) = learner().await;

    call(
        &app,
        &token,
        "send_feedback",
        json!({ "message": "First", "share_with_liquidsrs": true }),
    )
    .await;
    create!(Feedback {
        user_id: user.id,
        message: "Sent before the server asked",
        shared: None::<bool>,
    })
    .await
    .unwrap();

    let got = call(&app, &token, "send_feedback", json!({ "message": "Second" })).await;
    assert_eq!(got["status"], "saved", "{got}");
    assert_eq!(got["shared"], true, "{got}");
    http.assert_sent_count(2);
}

fn mistyped_sharing() -> Application {
    app::testing::configure().with_env("FEEDBACK_SHARING", "nevr").create()
}

#[laravel::test(app = mistyped_sharing)]
#[should_panic(expected = "FEEDBACK_SHARING is `nevr`")]
async fn a_mistyped_sharing_setting_stops_the_application_at_boot(_app: Application) {}

fn padded_sharing() -> Application {
    app::testing::configure()
        .with_env("FEEDBACK_SHARING", " never ")
        .create()
}

#[laravel::test(app = padded_sharing)]
async fn a_sharing_setting_is_read_without_the_space_around_it(app: Application) {
    app.boot().await.unwrap();

    assert_eq!(
        app.config().section::<app::config::feedback::Feedback>().sharing(),
        app::config::feedback::Sharing::Never
    );
}
