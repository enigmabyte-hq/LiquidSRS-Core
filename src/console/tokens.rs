use laravel::auth::UserProvider;
use laravel::console::{Console, command};
use laravel::model::create;

use crate::actions::tokens;
use crate::models::User;
use crate::support::names::Name;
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

    let name = match Name::new(&name) {
        Ok(name) => name,
        Err(error) => {
            console.error(format!("The token's name can't be used. {error}"));

            return Ok(1);
        }
    };

    let user = accounts::within(async || match User::first_where(User::email.eq(&email)).await? {
        Some(user) => Ok(user),
        None => create!(User { email: &email }).await,
    })
    .await??;

    let (_, plain_text) = database_scope::within(Some(&user), async || tokens::issue(&user, &name).await).await?;

    console.line(plain_text);
    console.success(format!("Created token `{name}` for {email}. It won't be shown again."));

    Ok(0)
}

/// List a learner's tokens, newest first, with when each was last used.
#[command("tokens:list")]
pub async fn list_tokens(
    /// The learner's email address.
    email: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    let Some(user) = learner(&email, console).await? else {
        return Ok(1);
    };

    let tokens = database_scope::within(Some(&user), async || tokens::list(&user).await).await?;

    if tokens.is_empty() {
        console.info(format!("{} has no tokens.", user.email));

        return Ok(0);
    }

    let rows: Vec<[String; 4]> = tokens
        .iter()
        .map(|token| {
            [
                token.id.to_string(),
                token.name.clone(),
                token.created_at.to_string(),
                token
                    .last_used_at
                    .map_or_else(|| "never".to_owned(), |used| used.to_string()),
            ]
        })
        .collect();

    console.table(["ID", "Name", "Created", "Last used"], rows);

    Ok(0)
}

/// Revoke one of a learner's tokens by the ID `tokens:list` shows.
#[command("tokens:revoke")]
pub async fn revoke_token(
    /// The learner's email address.
    email: String,
    /// The token's ID.
    id: u64,
    console: &mut Console,
) -> laravel::Result<u8> {
    let Some(user) = learner(&email, console).await? else {
        return Ok(1);
    };

    let revoked = database_scope::within(Some(&user), async || tokens::revoke(&user, id).await).await?;

    if !revoked {
        console.error(format!("{} has no token {id}.", user.email));

        return Ok(1);
    }

    console.success(format!("Revoked token {id} for {}.", user.email));

    Ok(0)
}

async fn learner(email: &str, console: &mut Console) -> laravel::Result<Option<User>> {
    let email = email.trim().to_lowercase();
    let user = accounts::Users.find_for_login(&email).await?;

    if user.is_none() {
        console.error(format!("There is no learner `{email}`."));
    }

    Ok(user)
}
