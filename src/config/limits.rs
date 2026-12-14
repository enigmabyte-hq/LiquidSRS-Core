use std::num::NonZeroU64;

use laravel::config::Section;

/// A limit is a number above zero. Unset, it doesn't apply; set to zero, the application doesn't
/// start.
#[derive(Debug, Clone, Section)]
pub struct Limits {
    /// The most cards one learner may keep. Unset, as on a server of your own, there is no limit.
    #[env("MOST_CARDS_PER_LEARNER")]
    pub most_cards_per_learner: Option<NonZeroU64>,
    /// The most bytes one learner's cards may hold, counting each card's front, back and HTML.
    /// Unset, there is no limit.
    #[env("MOST_CARD_BYTES_PER_LEARNER")]
    pub most_card_bytes_per_learner: Option<NonZeroU64>,
    /// The most bytes one learner's tutoring topics may hold, counting each topic's notes and
    /// each subskill's name and notes. Unset, there is no limit.
    #[env("MOST_TUTOR_BYTES_PER_LEARNER")]
    pub most_tutor_bytes_per_learner: Option<NonZeroU64>,
    /// The most bytes everything one learner owns may hold: every row of every table that is
    /// theirs. At that size they can add no decks, cards, topics or archives until they delete
    /// some; they can still study. Unset, there is no limit.
    #[env("MOST_STORAGE_BYTES_PER_LEARNER")]
    pub most_storage_bytes_per_learner: Option<NonZeroU64>,
    /// The most reviews one learner may record in a day. Unset, there is no limit.
    #[env("MOST_REVIEWS_PER_DAY")]
    pub most_reviews_per_day: Option<NonZeroU64>,
    /// The most reviews one learner may have after importing an archive. Recording a review is
    /// held to `MOST_REVIEWS_PER_DAY` instead. Unset, there is no limit.
    #[env("MOST_REVIEWS_PER_LEARNER")]
    pub most_reviews_per_learner: Option<NonZeroU64>,
    /// The most deleted decks and cards one learner may have remembered after importing an
    /// archive, which lists the ones deleted elsewhere. Unset, there is no limit.
    #[env("MOST_DELETED_PER_LEARNER")]
    pub most_deleted_per_learner: Option<NonZeroU64>,
    /// The most feedback notes one learner may send in a day. Unset, there is no limit.
    #[env("MOST_FEEDBACK_PER_DAY")]
    pub most_feedback_per_day: Option<NonZeroU64>,
    /// The most tool calls one learner's assistants may make over MCP in a minute, counted for the
    /// learner whichever token or address a call comes from. Past it a tool answers with how long
    /// to wait. Unset, there is no limit.
    #[env("MOST_MCP_CALLS_PER_MINUTE")]
    pub most_mcp_calls_per_minute: Option<NonZeroU64>,
    /// How long one query of a request may run, or wait for a lock, in seconds. Unset, there is
    /// no limit.
    #[env("LONGEST_QUERY_SECONDS")]
    pub longest_query_seconds: Option<NonZeroU64>,
    /// How many never-studied cards a learner starts in a day, unless they ask for another number.
    #[env("NEW_CARDS_PER_DAY", default = 20)]
    pub new_cards_per_day: u64,
}
