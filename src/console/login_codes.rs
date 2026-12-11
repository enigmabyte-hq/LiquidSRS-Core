use laravel::console::{Console, command};
use laravel::model::create;

use crate::actions::login_codes;
use crate::models::User;
use crate::support::{accounts, database_scope};

/// Print a one-time code for connecting an assistant on this server's approval page, creating
/// the account first when the email address is new. The code works once, for ten minutes.
#[command("login:code")]
pub async fn create_login_code(
    /// The learner's email address.
    email: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    let email = email.trim().to_lowercase();

    if !email.contains('@') {
        console.error(format!("`{email}` is not an email address."));

        return Ok(1);
    }

    let user = accounts::within(async || match User::first_where(User::email.eq(&email)).await? {
        Some(user) => Ok(user),
        None => create!(User { email: &email }).await,
    })
    .await??;

    let code = database_scope::within(Some(&user), async || login_codes::create(&user).await).await?;

    console.line(&code);
    console.success(format!(
        "Enter this code with {email} on the page your assistant opens. It works once, for ten minutes."
    ));

    Ok(0)
}
