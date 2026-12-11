//! `sync:link` reads the token from `SYNC_TOKEN` when it is set. This is the only test in its
//! binary, because it sets an environment variable for the whole process.

use app::models::{SyncLink, User};
use laravel::http::client;
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_link_command_reads_the_token_from_the_environment(app: Application) {
    let user = User::factory().create().await.unwrap();
    let _http = client::fake().with("*", json!({ "api": "v1", "archive": "/api/v1/archive" }));
    let link = async |token: &str| {
        // SAFETY: no other test runs in this binary, so nothing reads the environment meanwhile.
        unsafe { std::env::set_var("SYNC_TOKEN", token) };
        app.command_args(["sync:link", user.email.as_str(), "--server", "https://sync.example"])
    };

    link("from-the-environment").await.await.assert_successful();
    let saved = SyncLink::first_where(SyncLink::user_id.eq(user.id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.token.as_str(), "from-the-environment");

    link("   ")
        .await
        .expects_password("Token from the other server", "typed")
        .await
        .assert_successful();
    let saved = SyncLink::first_where(SyncLink::user_id.eq(user.id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.token.as_str(), "typed");
}
