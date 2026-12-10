//! A server may set how long one query of a request may run.

mod common;

use app::support::database_scope;
use laravel::db;
use laravel::testing::prelude::*;

use common::learner;

fn app_with_a_second_per_query() -> Application {
    app::testing::configure()
        .with_envs([("LONGEST_QUERY_SECONDS", "1")])
        .create()
}

async fn setting(name: &str) -> String {
    db::query!("SELECT current_setting({name})")
        .scalar::<String>()
        .await
        .unwrap()
        .unwrap()
}

#[laravel::test(app = app_with_a_second_per_query)]
async fn a_query_past_the_servers_time_fails_the_request(_app: Application) {
    let (user, _) = learner().await;

    let quick = database_scope::within(Some(&user), async || {
        db::query!("SELECT pg_sleep(0.01)").statement().await?;

        Ok((setting("statement_timeout").await, setting("lock_timeout").await))
    })
    .await
    .unwrap();
    assert_eq!(quick, ("1s".to_owned(), "1s".to_owned()));

    let slow = database_scope::within(Some(&user), async || {
        db::query!("SELECT pg_sleep(1.5)").statement().await?;

        Ok(())
    })
    .await;
    assert!(slow.is_err());

    assert_eq!(setting("statement_timeout").await, "0");
    assert_eq!(setting("lock_timeout").await, "0");
}

#[laravel::test]
async fn a_server_without_the_setting_gives_queries_all_the_time_they_take(_app: Application) {
    let (user, _) = learner().await;

    let inside = database_scope::within(Some(&user), async || Ok(setting("statement_timeout").await))
        .await
        .unwrap();

    assert_eq!(inside, "0");
}

fn app_with_no_seconds_per_query() -> Application {
    app::testing::configure()
        .with_envs([("LONGEST_QUERY_SECONDS", "0")])
        .create()
}

/// PostgreSQL reads a time of zero as no limit at all, so a limit is a number above zero.
#[laravel::test(app = app_with_no_seconds_per_query)]
#[should_panic(expected = "LONGEST_QUERY_SECONDS")]
async fn a_limit_of_zero_stops_the_application_at_boot(_app: Application) {}
