//! Study streaks: days in a row with a review, counted in the learner's time zone, with the longest
//! run kept and whether today is done yet.

use std::collections::BTreeSet;

use app::actions::study;
use app::models::User;
use app::support::database_scope;
use laravel::testing::prelude::*;
use laravel::time::civil::Date;
use laravel::time::tz::TimeZone;
use laravel::time::{Timestamp, ToSpan};
use proptest::prelude::*;
use serde_json::Value;

use crate::common::{call, learner, refused, samples, try_call};

async fn card(app: &Application, token: &str) -> u64 {
    let created = call(
        app,
        token,
        "create_cards",
        json!({ "deck": "Streaks", "cards": [{ "front": "Question", "back": "Answer" }] }),
    )
    .await;

    created["card_ids"][0].as_u64().unwrap()
}

async fn review(app: &Application, token: &str, card_id: u64) {
    call(
        app,
        token,
        "record_reviews",
        json!({ "reviews": [{ "card_id": card_id, "grade": "good" }] }),
    )
    .await;
}

async fn summary(app: &Application, token: &str, arguments: Value) -> Value {
    call(app, token, "study_summary", arguments).await
}

async fn choose(user: &User, time_zone: Option<&str>) -> laravel::Result<Option<String>> {
    database_scope::within(Some(user), async || study::choose_time_zone(user, time_zone).await).await
}

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

#[laravel::test]
async fn days_are_counted_in_utc_until_a_time_zone_is_chosen(app: Application) {
    let (_, token) = learner().await;
    let card_id = card(&app, &token).await;

    app.travel_to(at("2030-03-10T23:30:00Z"));
    review(&app, &token, card_id).await;
    app.travel_to(at("2030-03-11T02:00:00Z"));
    review(&app, &token, card_id).await;

    let got = summary(&app, &token, json!({})).await;

    assert_eq!(got["time_zone"], "UTC");
    assert_eq!(got["streak_days"], 2);
    assert_eq!(got["longest_streak_days"], 2);
    assert_eq!(got["studied_today"], true);
    assert_eq!(got["reviews_today"], 1);
}

#[laravel::test]
async fn a_chosen_time_zone_decides_which_day_a_review_falls_on(app: Application) {
    let (user, token) = learner().await;
    let card_id = card(&app, &token).await;

    app.travel_to(at("2030-03-10T23:30:00Z"));
    review(&app, &token, card_id).await;
    app.travel_to(at("2030-03-11T02:00:00Z"));
    review(&app, &token, card_id).await;

    assert_eq!(
        choose(&user, Some("America/New_York")).await.unwrap().as_deref(),
        Some("America/New_York")
    );

    let got = summary(&app, &token, json!({})).await;

    assert_eq!(got["time_zone"], "America/New_York");
    assert_eq!(got["streak_days"], 1);
    assert_eq!(got["longest_streak_days"], 1);
    assert_eq!(got["reviews_today"], 2);
}

#[laravel::test]
async fn a_time_zone_sent_with_the_call_counts_for_that_call_only(app: Application) {
    let (user, token) = learner().await;
    let card_id = card(&app, &token).await;

    app.travel_to(at("2030-03-10T23:30:00Z"));
    review(&app, &token, card_id).await;
    app.travel_to(at("2030-03-11T02:00:00Z"));
    review(&app, &token, card_id).await;

    let got = summary(&app, &token, json!({ "time_zone": "America/New_York" })).await;
    assert_eq!(got["time_zone"], "America/New_York");
    assert_eq!(got["streak_days"], 1);

    let got = summary(&app, &token, json!({})).await;
    assert_eq!(got["time_zone"], "UTC");
    assert_eq!(got["streak_days"], 2);
    assert_eq!(study_time_zone(&user).await, None);
}

async fn study_time_zone(user: &User) -> Option<String> {
    database_scope::within(Some(user), async || study::time_zone(user).await)
        .await
        .unwrap()
}

#[laravel::test]
async fn a_streak_holds_until_the_end_of_the_day_after_the_last_review(app: Application) {
    let (_, token) = learner().await;
    let card_id = card(&app, &token).await;

    for day in ["2030-03-01", "2030-03-02", "2030-03-03"] {
        app.travel_to(at(&format!("{day}T12:00:00Z")));
        review(&app, &token, card_id).await;
    }

    app.travel_to(at("2030-03-04T23:59:00Z"));
    let got = summary(&app, &token, json!({})).await;
    assert_eq!(got["streak_days"], 3);
    assert_eq!(got["studied_today"], false);

    app.travel_to(at("2030-03-05T00:01:00Z"));
    let got = summary(&app, &token, json!({})).await;
    assert_eq!(got["streak_days"], 0);
    assert_eq!(got["longest_streak_days"], 3);
}

#[laravel::test]
async fn the_longest_streak_outlasts_a_break(app: Application) {
    let (_, token) = learner().await;
    let card_id = card(&app, &token).await;

    for day in [
        "2030-03-01",
        "2030-03-02",
        "2030-03-03",
        "2030-03-04",
        "2030-03-06",
        "2030-03-07",
    ] {
        app.travel_to(at(&format!("{day}T12:00:00Z")));
        review(&app, &token, card_id).await;
    }

    let got = summary(&app, &token, json!({})).await;

    assert_eq!(got["streak_days"], 2);
    assert_eq!(got["longest_streak_days"], 4);
    assert_eq!(got["studied_today"], true);
}

/// A review dated after today, from an archive or a clock that was ahead, doesn't hide the streak
/// that runs up to today.
#[laravel::test]
async fn reviews_after_today_leave_the_current_streak_alone(app: Application) {
    let (user, token) = learner().await;
    let card_id = card(&app, &token).await;

    for day in ["2030-03-02", "2030-03-03", "2030-03-05"] {
        app.travel_to(at(&format!("{day}T12:00:00Z")));
        review(&app, &token, card_id).await;
    }
    app.travel_to(at("2030-03-03T18:00:00Z"));

    let got = database_scope::within(Some(&user), async || study::summary(&user, None).await)
        .await
        .unwrap();

    assert_eq!(got.streak_days, 2);
    assert!(got.studied_today);
    assert_eq!(got.longest_streak_days, 2);
}

#[laravel::test]
async fn an_unknown_time_zone_is_refused(app: Application) {
    let (user, token) = learner().await;

    for name in [
        "Mars/Olympus_Mons",
        "",
        "+05:00",
        "EST5EDT,M3.2.0,M11.1.0",
        &"A".repeat(200),
    ] {
        assert!(choose(&user, Some(name)).await.is_err(), "{name:?} was accepted");
        assert!(
            refused(&try_call(&app, &token, "study_summary", json!({ "time_zone": name })).await),
            "{name:?} was accepted"
        );
    }

    assert_eq!(study_time_zone(&user).await, None);
}

#[laravel::test]
async fn a_chosen_time_zone_can_be_cleared(app: Application) {
    let (user, token) = learner().await;

    choose(&user, Some("Asia/Kolkata")).await.unwrap();
    assert_eq!(study_time_zone(&user).await.as_deref(), Some("Asia/Kolkata"));
    assert_eq!(summary(&app, &token, json!({})).await["time_zone"], "Asia/Kolkata");

    assert_eq!(choose(&user, None).await.unwrap(), None);
    assert_eq!(study_time_zone(&user).await, None);
    assert_eq!(summary(&app, &token, json!({})).await["time_zone"], "UTC");
}

#[laravel::test]
async fn each_learner_keeps_their_own_time_zone(app: Application) {
    let (user, _) = learner().await;
    let (other, other_token) = learner().await;

    choose(&user, Some("Pacific/Auckland")).await.unwrap();

    assert_eq!(study_time_zone(&other).await, None);
    assert_eq!(summary(&app, &other_token, json!({})).await["time_zone"], "UTC");
}

/// Zones with whole, half and quarter hour offsets, daylight saving north and south, and the
/// date line.
const ZONES: [&str; 9] = [
    "UTC",
    "America/New_York",
    "America/St_Johns",
    "Europe/Berlin",
    "Asia/Kolkata",
    "Asia/Kathmandu",
    "Australia/Adelaide",
    "Pacific/Chatham",
    "Pacific/Kiritimati",
];

/// Hours to wait before each review, from a day's worth of small steps to a few days' gap.
fn waits() -> impl Strategy<Value = Vec<i64>> {
    prop::collection::vec(prop_oneof![4 => 1i64..=30, 1 => 31i64..=96], 1..16)
}

/// Days in a row with a review, counted back from today, or from yesterday if today has none.
fn current(days: &BTreeSet<Date>, today: Date) -> u32 {
    let mut day = if days.contains(&today) {
        today
    } else {
        today.yesterday().unwrap()
    };
    let mut streak = 0;

    while days.contains(&day) {
        streak += 1;
        day = day.yesterday().unwrap();
    }

    streak
}

fn longest(days: &BTreeSet<Date>) -> u32 {
    let (mut longest, mut run, mut previous) = (0, 0, None::<Date>);

    for &day in days {
        run = match previous {
            Some(previous) if previous.tomorrow().unwrap() == day => run + 1,
            _ => 1,
        };
        longest = u32::max(longest, run);
        previous = Some(day);
    }

    longest
}

#[laravel::test]
async fn streaks_agree_with_the_model_in_every_zone(app: Application) {
    for (case, (waits, zone, chosen)) in samples((waits(), 0..ZONES.len(), any::<bool>())).enumerate() {
        let zone = ZONES[zone];
        let tz = TimeZone::get(zone).unwrap();

        app.travel_back();
        app.travel_to(at("2030-01-01T00:00:00Z"));
        app.travel((200 * case as i64).days());

        let (user, token) = learner().await;
        let card_id = card(&app, &token).await;
        let arguments = if chosen {
            choose(&user, Some(zone)).await.unwrap();
            json!({})
        } else {
            json!({ "time_zone": zone })
        };
        let mut reviewed: Vec<Timestamp> = Vec::new();

        for (step, &hours) in waits.iter().enumerate() {
            app.travel(hours.hours());
            if step % 3 != 2 {
                review(&app, &token, card_id).await;
                reviewed.push(laravel::now().timestamp());
            }

            let now = laravel::now().timestamp();
            let today = now.to_zoned_datetime(tz.clone()).date();
            let days: BTreeSet<Date> = reviewed
                .iter()
                .map(|at| at.to_zoned_datetime(tz.clone()).date())
                .collect();
            let got = summary(&app, &token, arguments.clone()).await;
            let context = format!("{zone} at {now} after {reviewed:?}: {got}");

            assert_eq!(got["time_zone"], zone, "{context}");
            assert_eq!(got["streak_days"], current(&days, today), "{context}");
            assert_eq!(got["longest_streak_days"], longest(&days), "{context}");
            assert_eq!(got["studied_today"], days.contains(&today), "{context}");
            assert_eq!(
                got["reviews_today"],
                reviewed
                    .iter()
                    .filter(|at| at.to_zoned_datetime(tz.clone()).date() == today)
                    .count(),
                "{context}"
            );
        }
    }
}

proptest! {
    /// However the reviews fall, the current streak never beats the longest, and a streak today
    /// means today was studied or yesterday was.
    #[test]
    fn the_model_streaks_hold_together(offsets in prop::collection::btree_set(0i32..60, 0..30), today in 0i32..70) {
        let start = Date::new(2026, 1, 1).unwrap();
        let days: BTreeSet<Date> = offsets.iter().map(|&offset| start.checked_add(offset.days()).unwrap()).collect();
        let today = start.checked_add(today.days()).unwrap();
        let before_today: BTreeSet<Date> = days.iter().copied().filter(|&day| day <= today).collect();

        prop_assert!(current(&days, today) <= longest(&before_today));
        prop_assert_eq!(
            current(&days, today) > 0,
            days.contains(&today) || days.contains(&today.yesterday().unwrap())
        );
    }
}
