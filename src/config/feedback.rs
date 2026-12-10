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
    /// An unset or empty value asks. One that isn't `ask`, `never` or `team` shares nothing, and
    /// [`Feedback::check`] stops the application at boot before that is relied on.
    pub fn sharing(&self) -> Sharing {
        self.read().unwrap_or(Sharing::Never)
    }

    /// Fails for a `FEEDBACK_SHARING` value that isn't one of the three.
    pub fn check(&self) -> laravel::Result<()> {
        self.read().map(drop).ok_or_else(|| {
            laravel::Error::msg(format!(
                "FEEDBACK_SHARING is `{}`. Set it to `ask`, `never` or `team`, or leave it unset for `ask`.",
                self.sharing.as_deref().unwrap_or_default()
            ))
        })
    }

    fn read(&self) -> Option<Sharing> {
        match self.sharing.as_deref().map(str::trim) {
            None | Some("" | "ask") => Some(Sharing::Ask),
            Some("never") => Some(Sharing::Never),
            Some("team") => Some(Sharing::Team),
            Some(_) => None,
        }
    }

    pub fn url(&self) -> &str {
        self.url
            .as_deref()
            .filter(|url| !url.trim().is_empty())
            .unwrap_or(TEAM_URL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_to(sharing: Option<&str>) -> Feedback {
        Feedback {
            sharing: sharing.map(str::to_owned),
            url: None,
        }
    }

    #[test]
    fn an_unset_or_empty_setting_asks() {
        for unset in [None, Some(""), Some("  "), Some("ask")] {
            assert_eq!(set_to(unset).sharing(), Sharing::Ask);
            assert!(set_to(unset).check().is_ok());
        }
    }

    #[test]
    fn an_unknown_setting_shares_nothing_and_fails_the_check() {
        for unknown in ["nevr", "Never", "yes", "team,ask"] {
            assert_eq!(set_to(Some(unknown)).sharing(), Sharing::Never);
            assert!(set_to(Some(unknown)).check().is_err());
        }
    }
}
