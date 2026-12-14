#[cfg(feature = "github")]
use crate::sources::github::GitHubError;
#[cfg(feature = "jira")]
use crate::sources::jira::JiraError;
use crate::{
    domain::{ThreadId, TicketKey},
    failure::FailureKind,
    store::{Source, StoreError},
};
#[cfg(feature = "github")]
use jiff::Timestamp;
use std::{error::Error as StdError, sync::Arc, time::Duration};
use thiserror::Error;

/// Error returned by an external source adapter
#[derive(Debug, Error)]
#[error("{message}")]
pub struct SourceError {
    message: String,
    kind: FailureKind,
    retry_after: Option<Duration>,
    #[source]
    source: Option<Box<dyn StdError + Send + Sync + 'static>>,
}

impl SourceError {
    /// Create an error with a user-facing message
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: FailureKind::Other,
            retry_after: None,
            source: None,
        }
    }

    /// Create a rate-limit error carrying an optional server retry hint
    #[must_use]
    pub fn rate_limited(message: impl Into<String>, retry_after: Option<Duration>) -> Self {
        Self {
            message: message.into(),
            kind: FailureKind::RateLimited,
            retry_after,
            source: None,
        }
    }

    /// Create a timeout error for a source operation
    #[must_use]
    pub fn timeout(source: Source, timeout: Duration) -> Self {
        Self::new(format!(
            "{source} request timed out after {}s",
            timeout.as_secs()
        ))
        .with_kind(FailureKind::Timeout)
    }

    /// Wrap an underlying source client error, preserving its error chain
    #[must_use]
    pub fn with_source(error: impl StdError + Send + Sync + 'static) -> Self {
        Self::from_error_with_retry_after(error, None)
    }

    /// Wrap an underlying source client error together with a rate-limit retry hint
    #[must_use]
    pub fn from_error_with_retry_after(
        error: impl StdError + Send + Sync + 'static,
        retry_after: Option<Duration>,
    ) -> Self {
        Self {
            message: error.to_string(),
            kind: FailureKind::Other,
            retry_after,
            source: Some(Box::new(error)),
        }
    }

    /// Set what kind of failure this is, for [`Self::kind`]
    #[must_use]
    pub const fn with_kind(mut self, kind: FailureKind) -> Self {
        self.kind = kind;
        self
    }

    /// Attach a rate-limit retry hint to this error
    #[must_use]
    pub const fn with_retry_after(mut self, retry_after: Duration) -> Self {
        self.retry_after = Some(retry_after);
        self
    }

    /// Human-readable message suitable for persisting in `sync_state.last_error`
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// What kind of failure this is, safe to log where [`Self::message`] is not
    #[must_use]
    pub const fn kind(&self) -> FailureKind {
        self.kind
    }

    /// Minimum wait requested by the upstream service before retrying, if any
    #[must_use]
    pub const fn retry_after(&self) -> Option<Duration> {
        self.retry_after
    }
}

#[cfg(feature = "jira")]
impl From<JiraError> for SourceError {
    fn from(error: JiraError) -> Self {
        let retry_after = match &error {
            JiraError::RateLimited { retry_after } => *retry_after,
            _ => None,
        };
        let kind = error.failure_kind();
        Self::from_error_with_retry_after(error, retry_after).with_kind(kind)
    }
}

#[cfg(feature = "github")]
impl From<GitHubError> for SourceError {
    fn from(error: GitHubError) -> Self {
        let retry_after = match &error {
            GitHubError::RateLimited {
                retry_after,
                resets_at,
            } => github_retry_after(*retry_after, *resets_at, Timestamp::now()),
            _ => None,
        };
        let kind = error.failure_kind();
        Self::from_error_with_retry_after(error, retry_after).with_kind(kind)
    }
}

#[cfg(feature = "github")]
fn github_retry_after(
    retry_after: Option<Duration>,
    resets_at: Option<Timestamp>,
    now: Timestamp,
) -> Option<Duration> {
    let reset_wait =
        resets_at.map(|at| Duration::try_from(now.duration_until(at)).unwrap_or(Duration::ZERO));
    match (retry_after, reset_wait) {
        (Some(delay), Some(reset)) => Some(delay.max(reset)),
        (Some(delay), None) => Some(delay),
        (None, Some(reset)) => Some(reset),
        (None, None) => None,
    }
}

/// Errors returned by [`crate::sync::SyncService`] operations
#[derive(Debug, Error)]
pub enum SyncError {
    /// Local `SQLite` store operation failed
    #[error("store error: {0}")]
    Store(#[source] Arc<StoreError>),

    /// Action or single-source refresh targeted a source that was not registered
    #[error("source `{0}` is not configured")]
    SourceNotConfigured(Source),

    /// Remote action call failed before state could be updated
    #[error("action against `{source}` failed: {error}")]
    ActionFailed {
        source: Source,
        #[source]
        error: SourceError,
    },

    /// In-flight refresh task ended without publishing a result
    #[error("refresh task ended unexpectedly")]
    RefreshAborted,

    /// No current thread has a context with this key
    #[error("that conversation is no longer in the inbox")]
    UnknownContext(String),

    /// No current thread has this id
    #[error("that work item is no longer in the inbox")]
    UnknownThread(ThreadId),

    /// A ticket cannot be related to itself
    #[error("{0} cannot be related to itself")]
    SelfRelation(TicketKey),

    /// The ticket the user tried to add is already in that work item
    #[error("{0} is already in this work item")]
    AlreadyInItem(TicketKey),

    /// Jira did not return the ticket the user tried to add, for this reason
    #[error("{0}")]
    TicketUnavailable(String),

    /// A link was asked for, but the work item has no ticket to link to
    #[error("this work item has no ticket to link to")]
    NoTicketToLink,
}

impl SyncError {
    /// What kind of failure this is, safe to log where the message is not
    #[must_use]
    pub const fn failure_kind(&self) -> FailureKind {
        match self {
            Self::Store(_) => FailureKind::Store,
            Self::SourceNotConfigured(_) => FailureKind::NotConfigured,
            Self::ActionFailed { error, .. } => error.kind(),
            Self::RefreshAborted => FailureKind::Internal,
            Self::UnknownContext(_)
            | Self::UnknownThread(_)
            | Self::SelfRelation(_)
            | Self::AlreadyInItem(_)
            | Self::NoTicketToLink => FailureKind::InvalidRequest,
            Self::TicketUnavailable(_) => FailureKind::NotFound,
        }
    }
}

impl From<StoreError> for SyncError {
    fn from(error: StoreError) -> Self {
        Self::Store(Arc::new(error))
    }
}

/// Result alias for sync service operations
pub type Result<T> = std::result::Result<T, SyncError>;

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_none, assert_ok, assert_some_eq};
    use rstest::rstest;

    #[cfg(feature = "jira")]
    #[test]
    fn maps_jira_rate_limit_hint() {
        let err = SourceError::from(JiraError::RateLimited {
            retry_after: Some(Duration::from_secs(45)),
        });
        assert_some_eq!(err.retry_after(), Duration::from_secs(45));
        assert!(err.message().contains("rate limiting"));
    }

    #[cfg(feature = "github")]
    #[rstest]
    #[case::retry_after_only(Some(Duration::from_secs(30)), None, Some(Duration::from_secs(30)))]
    #[case::future_reset_only(None, Some("2026-12-11T10:02:00Z"), Some(Duration::from_secs(120)))]
    #[case::past_reset_clamps_to_zero(None, Some("2026-12-11T09:59:00Z"), Some(Duration::ZERO))]
    #[case::picks_longer_of_retry_after_and_reset(
        Some(Duration::from_secs(30)),
        Some("2026-12-11T10:02:00Z"),
        Some(Duration::from_secs(120))
    )]
    #[case::no_hint(None, None, None)]
    fn resolves_github_retry_hint(
        #[case] retry_after: Option<Duration>,
        #[case] resets_at: Option<&str>,
        #[case] expected: Option<Duration>,
    ) {
        let now: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
        let resets_at = resets_at.map(|raw| assert_ok!(raw.parse::<Timestamp>()));
        let actual = github_retry_after(retry_after, resets_at, now);
        match expected {
            Some(duration) => {
                assert_some_eq!(actual, duration);
            }
            None => {
                assert_none!(actual);
            }
        }
    }
}
