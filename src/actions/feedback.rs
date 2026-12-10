use std::num::NonZeroU64;

use laravel::http::client;
use laravel::model::create;
use laravel::prelude::*;
use serde::Serialize;
use serde_json::{Value, json};

use crate::actions::refusals::{Limit, over, refuse};
use crate::config::feedback::{Feedback as Settings, Sharing};
use crate::models::{Feedback, User};
use crate::support::{counts, limits};

pub const LONGEST_MESSAGE: usize = 4_000;
pub const LARGEST_CONTEXT: usize = 2_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Delivery {
    ThisServer,
    Team,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Outcome {
    /// Nothing was saved: the learner hasn't said whether their feedback may go to the team.
    Choose,
    Saved {
        id: u64,
        shared: bool,
        delivered_to: Delivery,
        /// The learner agreed to share, but the team's server couldn't be reached.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        sharing_failed: bool,
    },
}

/// Save a learner's feedback, and pass it on to the LiquidSRS team when they agree. `share` is
/// their answer when asked; without one, their last answer stands.
pub async fn send(user: &User, message: &str, context: Option<Value>, share: Option<bool>) -> laravel::Result<Outcome> {
    let message = message.trim();

    if message.is_empty() {
        return Err(refuse("Say what the feedback is."));
    }
    if message.chars().count() > LONGEST_MESSAGE {
        return Err(refuse(format!("Feedback may be up to {LONGEST_MESSAGE} characters.")));
    }
    if context
        .as_ref()
        .is_some_and(|context| context.to_string().len() > LARGEST_CONTEXT)
    {
        return Err(refuse(format!(
            "The feedback context may be up to {LARGEST_CONTEXT} bytes of JSON."
        )));
    }

    let settings = laravel::config().section::<Settings>().clone();
    let shared = match settings.sharing() {
        Sharing::Team => None,
        Sharing::Never => Some(false),
        Sharing::Ask => match share {
            Some(answer) => Some(answer),
            None => match last_answer(user).await? {
                Some(answer) => Some(answer),
                None => return Ok(Outcome::Choose),
            },
        },
    };

    if let Some(most) = limits::of(user.id).await?.most_feedback_per_day.map(NonZeroU64::get) {
        counts::hold(user.id).await?;

        let today = Feedback::query()
            .filter(Feedback::user_id.eq(user.id) & Feedback::created_at.ge(laravel::now().start_of_day()?))
            .count()
            .await?;

        if today >= most {
            return Err(over(
                Limit::FeedbackPerDay,
                format!("A learner may send up to {most} feedback notes a day."),
            ));
        }
    }

    let feedback = create!(Feedback {
        user_id: user.id,
        message,
        context: context.clone(),
        shared,
    })
    .await?;

    let delivered_to = match settings.sharing() {
        Sharing::Team => Delivery::Team,
        _ if shared == Some(true) => Delivery::Team,
        _ => Delivery::ThisServer,
    };
    let sharing_failed = shared == Some(true) && !forward(settings.url(), message, context.as_ref()).await;

    Ok(Outcome::Saved {
        id: feedback.id,
        shared: delivered_to == Delivery::Team && !sharing_failed,
        delivered_to: if sharing_failed {
            Delivery::ThisServer
        } else {
            delivered_to
        },
        sharing_failed,
    })
}

async fn last_answer(user: &User) -> laravel::Result<Option<bool>> {
    Ok(Feedback::query()
        .filter(Feedback::user_id.eq(user.id) & Feedback::shared.is_not_null())
        .order_by(Feedback::id.desc())
        .first()
        .await?
        .and_then(|feedback| feedback.shared))
}

/// Only the note, where it came from in the app, and this server's version leave the server.
async fn forward(url: &str, message: &str, context: Option<&Value>) -> bool {
    let sent = client::post(url)
        .json(json!({
            "message": message,
            "context": context,
            "version": env!("CARGO_PKG_VERSION"),
        }))
        .timeout(5.seconds())
        .await;

    match sent {
        Ok(response) if response.successful() => true,
        Ok(response) => {
            tracing::warn!(status = %response.status(), "the LiquidSRS team's server refused feedback");
            false
        }
        Err(error) => {
            tracing::warn!(error = ?error, "feedback could not reach the LiquidSRS team's server");
            false
        }
    }
}
