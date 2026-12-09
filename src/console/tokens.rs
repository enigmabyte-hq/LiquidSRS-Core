use laravel::console::{Console, command};
use laravel::model::create;

use crate::models::{ApiToken, User};
use crate::support::{accounts, database_scope};

/// Create a personal access token for an AI assistant, creating the account first when the email
/// address is new. The token is shown once; only its hash is stored.
#[command("tokens:create")]
pub async fn create_token(
    /// The learner's email address.
    email: String,
    /// A name to recognise the token by, such as the assistant it is for.
    #[arg(long, default_value = "Assistant")]
    name: String,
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

    let (_, plain_text) = database_scope::within(Some(&user), async || ApiToken::issue(&user, &name).await).await?;

    console.line(plain_text);
    console.success(format!("Created token `{name}` for {email}. It won't be shown again."));

    Ok(0)
}
