use laravel::config::Section;

#[derive(Debug, Clone, Section)]
pub struct Limits {
    /// The most cards one learner may keep. Unset, as on a server of your own, there is no limit.
    #[env("MOST_CARDS_PER_LEARNER")]
    pub most_cards_per_learner: Option<u64>,
    /// The most bytes one learner's cards may hold, counting each card's front, back and HTML.
    /// Unset, there is no limit.
    #[env("MOST_CARD_BYTES_PER_LEARNER")]
    pub most_card_bytes_per_learner: Option<u64>,
    /// The most reviews one learner may record in a day. Unset, there is no limit.
    #[env("MOST_REVIEWS_PER_DAY")]
    pub most_reviews_per_day: Option<u64>,
    /// The most feedback notes one learner may send in a day. Unset, there is no limit.
    #[env("MOST_FEEDBACK_PER_DAY")]
    pub most_feedback_per_day: Option<u64>,
    /// How long one query of a request may run, or wait for a lock, in seconds. Unset, there is
    /// no limit.
    #[env("LONGEST_QUERY_SECONDS")]
    pub longest_query_seconds: Option<u64>,
    /// How many never-studied cards a learner starts in a day, unless they ask for another number.
    #[env("NEW_CARDS_PER_DAY", default = 20)]
    pub new_cards_per_day: u64,
}
