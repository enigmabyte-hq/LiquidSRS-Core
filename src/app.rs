use laravel::Application;
use laravel::foundation::ApplicationBuilder;

use crate::config::database::ACCOUNTS;
use crate::config::feedback::Feedback;
use crate::http::middleware::{add_security_headers, restrict_database_access};
use crate::routes;
use crate::support::limits::LearnerLimits;
use crate::support::{accounts, credentials, storage};

laravel::db::migrations!(fn migrations = "database/migrations");

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_envs(credentials::from_systemd())
        // The framework's own tables are out of reach of the connection that serves learners' data.
        .with_envs([
            ("SESSION_CONNECTION", ACCOUNTS),
            ("DB_CACHE_CONNECTION", ACCOUNTS),
            ("DB_CACHE_LOCK_CONNECTION", ACCOUNTS),
            ("DB_QUEUE_CONNECTION", ACCOUNTS),
            ("DB_QUEUE_FAILED_CONNECTION", ACCOUNTS),
        ])
        // Debug pages show errors, routes and requests to whoever triggers one, so production
        // never turns them on, whatever APP_DEBUG says. Production is also what a missing APP_ENV means.
        .with_config(|config, _| {
            if config.app.env.is_production() {
                config.app.debug = false;
            }
        })
        .booted(async |_| laravel::config().section::<Feedback>().check())
        .with_migrations(migrations())
        .with_schema(laravel::db::schema!("database/schema"))
        // Learners sign in on the pages of an app built on the core; assistants use bearer tokens.
        .with_auth(|auth, _| {
            auth.session::<accounts::Users>();
        })
        .with_services(|app| {
            app.singleton(async |_| Ok(accounts::Users));
            app.singleton(async |_| Ok(LearnerLimits::from_settings()));
            app.singleton(async |_| Ok(storage::Measured::default()));
        })
        .with_routing(|routing, _| {
            routing
                .web(routes::web::routes)
                .api(routes::api::routes)
                .api_prefix("/api/v1")
                .routes(routes::mcp::routes)
                .health("/up");
            #[cfg(feature = "oauth")]
            routing.routes(routes::oauth::routes);
        })
        .with_middleware(|middleware, _| {
            // The app sits behind a reverse proxy on the same machine, which handles HTTPS.
            middleware
                .trust_proxies(["127.0.0.1/32", "::1/128"])
                .append(add_security_headers);
            middleware.web(|web| {
                web.prepend(restrict_database_access);
            });
            middleware.api(|api| {
                api.prepend(restrict_database_access);
            });
        })
}

pub fn create() -> Application {
    configure().create()
}
