//! Syncing a learner's account with another LiquidSRS server, such as their own server with
//! liquidsrs.com. A sync reads the other server's archive and imports it here, then sends this
//! server's archive there, so both end up with the same decks, cards and reviews.

use laravel::http::client::{self, Response};
use laravel::model::{create, update};
use laravel::prelude::*;
use serde::Deserialize;

use crate::actions::archives::{self, Archive, Imported};
use crate::actions::refusals::refuse;
use crate::models::{SyncLink, User};
use crate::support::database_scope;

/// The server a learner syncs with when they don't name one.
pub const DEFAULT_SERVER: &str = "https://liquidsrs.com";

const ARCHIVE_PATH: &str = "/api/v1/archive";
/// How much of another server's message is shown.
const LONGEST_MESSAGE: usize = 500;

/// What one sync changed on each side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Synced {
    pub here: Imported,
    pub there: Imported,
}

#[derive(Deserialize)]
struct Version {
    api: String,
    #[serde(default)]
    archive: Option<String>,
}

/// Remembers the server `user` syncs with and the token that signs them in there, after checking
/// that it is a LiquidSRS server that takes archives. Replaces the server they synced with before.
///
/// Runs its own database scopes, so that no transaction waits on the other server.
pub async fn link(user: &User, url: &str, token: &str) -> laravel::Result<SyncLink> {
    let url = server_url(url)?;
    let token = token.trim();

    if token.is_empty() {
        return Err(refuse("Give the token from the other server."));
    }

    let response = reach(
        client::get(format!("{url}/api/v1/version")).timeout(10.seconds()).await,
        &url,
    )?;
    let version: Option<Version> = response.json().ok();

    if !version.is_some_and(|version| version.api == "v1" && version.archive.as_deref() == Some(ARCHIVE_PATH)) {
        return Err(refuse(format!("{url} isn't a LiquidSRS server that can sync.")));
    }

    database_scope::within(Some(user), async || {
        SyncLink::query().filter(SyncLink::user_id.eq(user.id)).delete().await?;

        create!(SyncLink {
            user_id: user.id,
            url: url.as_str(),
            token: token.to_owned(),
        })
        .await
    })
    .await
}

/// The server `user` syncs with, if they linked one.
pub async fn linked(user: &User) -> laravel::Result<Option<SyncLink>> {
    database_scope::within(Some(user), async || {
        SyncLink::first_where(SyncLink::user_id.eq(user.id)).await
    })
    .await
}

/// Syncs `user` with the server they linked: imports its archive here, then sends this server's
/// archive there. Returns `None` when they haven't linked one.
///
/// Runs its own database scopes, so that no transaction waits on the other server.
pub async fn run(user: &User) -> laravel::Result<Option<Synced>> {
    let Some(mut link) = linked(user).await? else {
        return Ok(None);
    };
    let url = format!("{}{ARCHIVE_PATH}", link.url);

    let pulled = reach(
        client::get(&url).token(&*link.token).timeout(120.seconds()).await,
        &link.url,
    )?;
    let theirs: Archive = answer(&pulled, &link.url)?;

    let here = database_scope::within(Some(user), async || Box::pin(archives::import(user, &theirs)).await).await?;
    let ours = database_scope::within(Some(user), async || archives::export(user).await).await?;

    let pushed = reach(
        client::post(&url)
            .token(&*link.token)
            .json(&ours)
            .timeout(120.seconds())
            .await,
        &link.url,
    )?;
    let there: Imported = answer(&pushed, &link.url)?;

    database_scope::within(Some(user), async || {
        update!(link {
            last_synced_at: Some(laravel::now().timestamp())
        })
        .await
    })
    .await?;

    Ok(Some(Synced { here, there }))
}

/// The other server's base URL without a trailing slash. Tokens only travel over HTTPS, except
/// to a server on this machine.
fn server_url(url: &str) -> laravel::Result<String> {
    let url = url.trim().trim_end_matches('/');
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let host = rest.split(['/', ':']).next().unwrap_or_default();
    let on_this_machine = rest.starts_with("[::1]") || matches!(host, "localhost" | "127.0.0.1");

    let shaped = !rest.is_empty()
        && !rest.contains(['@', '?', '#'])
        && !rest.chars().any(char::is_whitespace)
        && (scheme == "https" || (scheme == "http" && on_this_machine));

    if !shaped {
        return Err(refuse(format!(
            "{url} isn't a server address this can sync with. Use https://, or http:// for a server on this machine."
        )));
    }

    Ok(url.to_owned())
}

fn reach(sent: Result<Response, client::Error>, url: &str) -> laravel::Result<Response> {
    sent.map_err(|error| refuse(format!("Couldn't reach {url}: {error}")))
}

/// The other server's answer, or what it said when it refused.
fn answer<T: serde::de::DeserializeOwned>(response: &Response, url: &str) -> laravel::Result<T> {
    if response.status() == StatusCode::UNAUTHORIZED {
        return Err(refuse(format!(
            "{url} didn't accept the token. Link again with a new one."
        )));
    }
    if !response.successful() {
        let message = response
            .json::<serde_json::Value>()
            .ok()
            .and_then(|body| body.get("message").and_then(|message| message.as_str()).map(printable))
            .unwrap_or_else(|| format!("it answered {}", response.status()));

        return Err(refuse(format!("{url} refused the sync: {message}")));
    }

    response
        .json()
        .map_err(|error| refuse(format!("{url} sent something that isn't a LiquidSRS archive: {error}")))
}

/// The start of another server's message without control characters, which is safe to print.
fn printable(message: &str) -> String {
    message
        .chars()
        .filter(|letter| !letter.is_control())
        .take(LONGEST_MESSAGE)
        .collect()
}
