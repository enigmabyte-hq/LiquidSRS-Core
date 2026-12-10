//! The limits that apply to one learner. Out of the box they are the server's settings, the same
//! for everyone. An application built on this one registers its own [`LearnerLimits`] to give
//! each learner theirs, for example by plan:
//!
//! ```ignore
//! .with_services(|app| {
//!     app.singleton(async |_| Ok(LearnerLimits::new(async |user_id| plan_limits(user_id).await)));
//! })
//! ```
//!
//! `LONGEST_QUERY_SECONDS` is set before a request knows its learner, so it stays a setting.

use std::pin::Pin;

use crate::config::limits::Limits;

type Limited = Pin<Box<dyn Future<Output = laravel::Result<Limits>> + Send>>;

pub struct LearnerLimits {
    resolve: Box<dyn Fn(u64) -> Limited + Send + Sync>,
}

impl LearnerLimits {
    /// Limits found by `resolve`, which is given the learner's id each time an action needs them.
    pub fn new<F, Fut>(resolve: F) -> Self
    where
        F: Fn(u64) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = laravel::Result<Limits>> + Send + 'static,
    {
        Self {
            resolve: Box::new(move |user_id| Box::pin(resolve(user_id))),
        }
    }

    /// The server's settings for every learner.
    pub fn from_settings() -> Self {
        Self::new(async |_| Ok(laravel::config().section::<Limits>().clone()))
    }

    pub async fn of(&self, user_id: u64) -> laravel::Result<Limits> {
        (self.resolve)(user_id).await
    }
}

/// The limits that apply to the learner with this id.
pub async fn of(user_id: u64) -> laravel::Result<Limits> {
    laravel::resolve::<LearnerLimits>().await?.of(user_id).await
}
