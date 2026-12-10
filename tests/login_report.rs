//! The server's report on its own database login. The report is made once per process, so this
//! file holds only this test.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use app::support::database_scope;
use laravel::testing::prelude::*;
use tracing::field::{Field, Visit};
use tracing::instrument::WithSubscriber;
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

/// Counts the warnings that the server's login can read every learner's rows.
#[derive(Clone, Default)]
struct Reports(Arc<AtomicUsize>);

struct Message(String);

impl Visit for Message {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }
}

impl Subscriber for Reports {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut message = Message(String::new());
        event.record(&mut message);

        if *event.metadata().level() == Level::WARN && message.0.contains("every learner's rows") {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// The application in production, on the test database, which it leaves as it is.
fn production() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_ENV", "production"),
            ("CACHE_STORE", "memory"),
            ("SESSION_DRIVER", "memory"),
        ])
        .create()
}

/// The tests log in as the owner of the tables, which a production server reports once.
#[laravel::test(app = production)]
async fn a_production_server_reports_a_login_that_sees_every_row_once(_app: Application) {
    let reports = Reports::default();

    for _ in 0..3 {
        database_scope::report_login_once()
            .with_subscriber(reports.clone())
            .await;
    }

    assert_eq!(reports.0.load(Ordering::SeqCst), 1);
}
