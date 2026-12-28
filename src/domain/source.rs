use serde::{Deserialize, Serialize};
use strum::{Display, EnumIter, EnumString, IntoStaticStr};

/// External service tocca syncs from, each with its own token
///
/// Its lowercase name is stored in `SQLite`, names the token in the credential
/// store, and is the argument of `tocca auth`. The UI lists the sources in
/// this order.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    Display,
    EnumIter,
    EnumString,
    IntoStaticStr,
)]
#[strum(serialize_all = "lowercase")]
pub enum Source {
    Jira,
    GitHub,
    Slack,
}

impl Source {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        self.into()
    }

    /// The service's name as it writes it
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Jira => "Jira",
            Self::GitHub => "GitHub",
            Self::Slack => "Slack",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_err, assert_ok_eq};
    use rstest::rstest;

    #[rstest]
    #[case::jira("jira", Source::Jira)]
    #[case::github("github", Source::GitHub)]
    #[case::slack("slack", Source::Slack)]
    fn parses_known_sources(#[case] raw: &str, #[case] expected: Source) {
        assert_ok_eq!(raw.parse::<Source>(), expected);
        assert_eq!(expected.as_str(), raw);
        assert_eq!(expected.to_string(), raw);
    }

    #[test]
    fn rejects_unknown_sources() {
        assert_err!("Jira".parse::<Source>());
    }
}
