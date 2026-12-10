//! Names a learner gives things: decks, tutoring topics, subskills, concepts and areas.

use std::fmt;

/// A name with the space around it trimmed, at least one character and at most
/// [`Name::LONGEST`]. Actions take a `Name`, so text that wasn't checked can't reach them:
///
/// ```compile_fail
/// use app::support::names::Name;
///
/// let unchecked = Name(" Spanish ".to_owned());
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Name(String);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameError {
    Empty,
    TooLong,
}

impl Name {
    pub const LONGEST: usize = 120;

    pub fn new(text: &str) -> Result<Self, NameError> {
        let text = text.trim();

        if text.is_empty() {
            Err(NameError::Empty)
        } else if text.chars().count() > Self::LONGEST {
            Err(NameError::TooLong)
        } else {
            Ok(Self(text.to_owned()))
        }
    }

    /// The name with `prefix` before it, which may take it past the longest a learner may type.
    pub(crate) fn after(prefix: &str, name: &Name) -> Self {
        Self(format!("{prefix}{}", name.0))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Name {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl fmt::Display for NameError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("A name can't be empty."),
            Self::TooLong => write!(formatter, "A name may be up to {} characters.", Name::LONGEST),
        }
    }
}

impl std::error::Error for NameError {}
