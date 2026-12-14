//! How an action says no. A refusal is a 422 whose message is meant for whoever sent the
//! request, and it names the limit that was reached when there is one.

use std::fmt;

/// A limit on what one learner keeps or does in a day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Limit {
    Cards,
    CardBytes,
    TutorBytes,
    ReviewsPerDay,
    Reviews,
    Deleted,
    FeedbackPerDay,
    Decks,
    Tokens,
    Topics,
    Subskills,
    Concepts,
    Storage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    limit: Option<Limit>,
    message: String,
}

impl Refusal {
    /// The refusal behind an error an action returned, when it is one.
    pub fn of(error: &laravel::Error) -> Option<&Self> {
        error.downcast_ref()
    }

    /// The limit that was reached, or `None` for input the action can't take.
    pub fn limit(&self) -> Option<Limit> {
        self.limit
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

/// Refuses input the action can't take.
pub(crate) fn refuse(message: impl Into<String>) -> laravel::Error {
    refusal(None, message.into())
}

/// Refuses what would go past `limit`.
pub(crate) fn over(limit: Limit, message: impl Into<String>) -> laravel::Error {
    refusal(Some(limit), message.into())
}

fn refusal(limit: Option<Limit>, message: String) -> laravel::Error {
    laravel::Error::new(422, Refusal { limit, message })
}
