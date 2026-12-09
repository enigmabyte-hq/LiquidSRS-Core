use laravel::config::Section;

pub const TEAM_URL: &str = "https://liquidsrs.com/api/v1/feedback";

#[derive(Debug, Clone, Section)]
pub struct Feedback {
    /// `ask` (the default) asks each learner once whether their feedback may go to the LiquidSRS
    /// team. `never` keeps all feedback on this server. `team` is for the team's own server.
    #[env("FEEDBACK_SHARING")]
    pub sharing: Option<String>,
    /// Where shared feedback is posted.
    #[env("FEEDBACK_URL")]
    pub url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sharing {
    Ask,
    Never,
    Team,
}

impl Feedback {
    pub fn sharing(&self) -> Sharing {
        match self.sharing.as_deref().map(str::trim) {
            Some("never") => Sharing::Never,
            Some("team") => Sharing::Team,
            _ => Sharing::Ask,
        }
    }

    pub fn url(&self) -> &str {
        self.url
            .as_deref()
            .filter(|url| !url.trim().is_empty())
            .unwrap_or(TEAM_URL)
    }
}
