//! Codes a learner asks for on the server's terminal and types on the approval page, so a server
//! with no mail or passwords can tell it is them.

use laravel::model::{create, update};
use laravel::time::SignedDuration;
use sha2::{Digest, Sha256};

use crate::models::{LoginCode, User};

pub const MOST_ATTEMPTS: i16 = 5;
const LIFETIME: SignedDuration = SignedDuration::from_mins(10);
/// Letters and digits that can't be mistaken for one another.
const ALPHABET: &str = "ABCDEFGHJKMNPQRSTVWXYZ23456789";
const LENGTH: usize = 8;

/// A new code for the learner, which replaces any earlier one.
pub async fn create(user: &User) -> laravel::Result<String> {
    let mut code = String::with_capacity(LENGTH);

    while code.len() < LENGTH {
        code.extend(
            laravel::str::random(64)
                .chars()
                .filter(|letter| ALPHABET.contains(*letter))
                .take(LENGTH.saturating_sub(code.len())),
        );
    }

    LoginCode::query()
        .filter(LoginCode::user_id.eq(user.id))
        .delete()
        .await?;
    create!(LoginCode {
        user_id: user.id,
        code_hash: hash(&code),
        expires_at: laravel::now()
            .timestamp()
            .checked_add(LIFETIME)
            .map_err(|error| laravel::Error::msg(error.to_string()))?,
    })
    .await?;

    Ok(code)
}

/// Whether `code` is the learner's current code. A code works once, and stops working after
/// [`MOST_ATTEMPTS`] wrong tries or ten minutes.
pub async fn redeem(user: &User, code: &str) -> laravel::Result<bool> {
    let Some(mut current) = LoginCode::query()
        .filter(LoginCode::user_id.eq(user.id) & LoginCode::expires_at.gt(laravel::now()))
        .lock_for_update()
        .first()
        .await?
    else {
        return Ok(false);
    };

    if current.attempts >= MOST_ATTEMPTS {
        return Ok(false);
    }

    let typed: String = code
        .chars()
        .filter(|letter| !letter.is_whitespace() && *letter != '-')
        .collect();

    if hash(&typed.to_ascii_uppercase()) == current.code_hash {
        LoginCode::query().filter(LoginCode::id.eq(current.id)).delete().await?;

        return Ok(true);
    }

    let attempts = current.attempts.saturating_add(1);
    update!(current { attempts }).await?;

    Ok(false)
}

fn hash(code: &str) -> String {
    hex::encode(Sha256::digest(code))
}
