use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::store::{Result, StoreError};

/// External service whose contexts are synced and cached in the local store
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Source {
    Jira,
    GitHub,
    Slack,
}

impl Source {
    /// Stable lowercase identifier stored in `SQLite` columns
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Jira => "jira",
            Self::GitHub => "github",
            Self::Slack => "slack",
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for Source {
    type Err = StoreError;

    fn from_str(raw: &str) -> Result<Self> {
        match raw {
            "jira" => Ok(Self::Jira),
            "github" => Ok(Self::GitHub),
            "slack" => Ok(Self::Slack),
            _ => Err(StoreError::InvalidStoredSource {
                raw: raw.to_owned(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use claims::{assert_err, assert_ok_eq};
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::jira("jira", Source::Jira)]
    #[case::github("github", Source::GitHub)]
    #[case::slack("slack", Source::Slack)]
    fn parses_known_sources(#[case] raw: &str, #[case] expected: Source) {
        assert_ok_eq!(raw.parse::<Source>(), expected);
        assert_eq!(expected.as_str(), raw);
        assert_eq!(expected.to_string(), raw);
    }

    #[rstest]
    #[case::empty("")]
    #[case::uppercase("Jira")]
    #[case::unknown("linear")]
    fn rejects_unknown_sources(#[case] raw: &str) {
        assert_err!(raw.parse::<Source>());
    }
}
