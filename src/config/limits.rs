use laravel::config::Section;

#[derive(Debug, Clone, Section)]
pub struct Limits {
    /// The most cards one learner may keep. Unset, as on a server of your own, there is no limit.
    #[env("MOST_CARDS_PER_LEARNER")]
    pub most_cards_per_learner: Option<u64>,
    /// How many never-studied cards a learner starts in a day, unless they ask for another number.
    #[env("NEW_CARDS_PER_DAY", default = 20)]
    pub new_cards_per_day: u64,
}
