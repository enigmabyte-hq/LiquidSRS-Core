//! The session guard's user provider, which reads and writes users on the accounts connection.

use app::models::User;
use app::support::accounts::Users;
use laravel::auth::{Authenticatable, UserProvider};
use laravel::hash::PasswordHash;
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_guard_finds_learners_by_id_and_email(_app: Application) {
    let ada = User::factory().create().await.unwrap();
    let grace = User::factory().create().await.unwrap();
    assert_eq!((ada.auth_id(), grace.auth_id()), (ada.id, grace.id));

    let by_id = Users.find(&ada.auth_id()).await.unwrap().unwrap();
    assert_eq!((by_id.id, &by_id.email), (ada.id, &ada.email));
    assert_eq!(by_id.auth_id(), ada.id);

    let by_email = Users.find_for_login(&ada.email).await.unwrap().unwrap();
    assert_eq!(by_email.id, ada.id);

    assert!(Users.find(&(ada.id + 1_000_000)).await.unwrap().is_none());
    assert!(Users.find_for_login("nobody@example.com").await.unwrap().is_none());
}

#[laravel::test]
async fn a_remember_token_is_saved_and_read_back(_app: Application) {
    let ada = User::factory().create().await.unwrap();
    let grace = User::factory().create().await.unwrap();
    assert_eq!(ada.remember_token(), None);

    let token = format!("remember-{}-{}", ada.id, laravel::now().timestamp().as_nanosecond());
    Users.update_remember_token(&ada, &token).await.unwrap();

    let ada = Users.find(&ada.id).await.unwrap().unwrap();
    assert_eq!(ada.remember_token(), Some(token.as_str()));

    let grace = Users.find(&grace.id).await.unwrap().unwrap();
    assert_eq!(grace.remember_token(), None);
}

#[laravel::test]
async fn nobody_can_set_a_password(_app: Application) {
    let ada = User::factory().create().await.unwrap();
    let hash = PasswordHash::from(format!("unusable-{}", ada.id));

    assert!(Users.update_password(&ada, &hash).await.is_err());
    assert!(ada.auth_password().is_none());
}
