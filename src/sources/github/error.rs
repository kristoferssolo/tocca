use crate::failure::FailureKind;
use jiff::Timestamp;
use reqwest::StatusCode;
use std::time::Duration;
use thiserror::Error;

/// An error fetching pull requests or review threads, or marking a draft ready
#[derive(Debug, Error)]
pub enum GitHubError {
    #[error("invalid GitHub API base URL")]
    InvalidApiBase,
    #[error("invalid GitHub organization or login")]
    InvalidSearchIdentity,
    #[error("invalid characters in GitHub token")]
    InvalidToken,
    #[error("GitHub rejected the token")]
    Unauthorized,
    #[error("GitHub rate limit exceeded")]
    RateLimited {
        retry_after: Option<Duration>,
        resets_at: Option<Timestamp>,
    },
    #[error("GitHub returned HTTP {0}")]
    Http(StatusCode),
    #[error("GitHub GraphQL errors: {messages:?}")]
    GraphQl { messages: Vec<String> },
    #[error("GitHub request failed")]
    Request(#[from] reqwest::Error),
    #[error("could not decode GitHub's GraphQL response")]
    Decode(#[from] serde_json::Error),
    #[error("GitHub GraphQL response is missing {0}")]
    MissingData(&'static str),
    #[error("GitHub returned an invalid pagination cursor")]
    InvalidCursor,
    #[error("GitHub search found {count} matches, exceeding its 1,000-result limit")]
    SearchLimit { count: u32 },
    #[error("#{number} is no longer open")]
    NotOpen { number: u64 },
    #[error("GitHub left #{number} a draft")]
    StillDraft { number: u64 },
    #[error("the GitHub merged PR lookback is out of range")]
    InvalidLookback(#[source] jiff::Error),
}

impl GitHubError {
    /// What kind of failure this is, for logs that must not carry its text
    #[must_use]
    pub fn failure_kind(&self) -> FailureKind {
        match self {
            Self::InvalidApiBase
            | Self::InvalidSearchIdentity
            | Self::InvalidToken
            | Self::InvalidLookback(_) => FailureKind::Config,
            Self::Unauthorized => FailureKind::Auth,
            Self::RateLimited { .. } => FailureKind::RateLimited,
            Self::Http(status) => FailureKind::Status(status.as_u16()),
            Self::GraphQl { .. }
            | Self::SearchLimit { .. }
            | Self::NotOpen { .. }
            | Self::StillDraft { .. } => FailureKind::Rejected,
            Self::Request(error) => FailureKind::of_request(error),
            Self::Decode(_) | Self::MissingData(_) | Self::InvalidCursor => {
                FailureKind::UnexpectedResponse
            }
        }
    }
}
