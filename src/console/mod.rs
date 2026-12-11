use laravel::auth::UserProvider;
use laravel::console::Console;

use crate::models::User;
use crate::support::accounts;

mod archives;
#[cfg(feature = "oauth")]
mod login_codes;
mod sync;
mod tokens;

/// The learner with this email address, or `None` after saying there is none.
pub(crate) async fn learner(email: &str, console: &mut Console) -> laravel::Result<Option<User>> {
    let email = email.trim().to_lowercase();
    let user = accounts::Users.find_for_login(&email).await?;

    if user.is_none() {
        console.error(format!("There is no learner `{email}`."));
    }

    Ok(user)
}
