use laravel::model::create;

use crate::models::{Deck, User};

pub async fn find_or_create(user: &User, name: &str) -> laravel::Result<Deck> {
    Deck::first_or_create(
        Deck::user_id.eq(user.id) & Deck::name.eq(name.trim()),
        create!(Deck { .. }),
    )
    .await
}
