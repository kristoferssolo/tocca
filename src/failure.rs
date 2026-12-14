//! Failure categories that are safe to log.

use std::fmt;

/// Why an operation failed, without any text from the failure itself
///
/// Logs record this instead of the error: error messages can carry response
/// bodies, request URLs, or ticket and message text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// No connection, a TLS failure, or a broken response
    Network,
    /// The request or the whole operation ran past its time limit
    Timeout,
    /// The service asked tocca to slow down
    RateLimited,
    /// The token is missing, wrong, revoked, or expired
    Auth,
    /// The account may not do or read this
    Forbidden,
    /// The service has nothing there, or hides it from the account
    NotFound,
    /// Any other unsuccessful HTTP status
    Status(u16),
    /// A response without the expected shape or values
    UnexpectedResponse,
    /// The service understood the request and refused it
    Rejected,
    /// Settings or a token the client cannot work with
    Config,
    /// The source or service needed for this is not set up
    NotConfigured,
    /// The request no longer matches the inbox, or is invalid
    InvalidRequest,
    /// The local database could not be read or written
    Store,
    /// A tocca task ended without an answer
    Internal,
    /// Anything without a more specific category
    Other,
}

impl FailureKind {
    /// The category of a request that did not complete
    #[cfg(any(feature = "github", feature = "jira", feature = "slack"))]
    #[must_use]
    pub fn of_request(error: &reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else if error.is_decode() {
            Self::UnexpectedResponse
        } else {
            Self::Network
        }
    }

    /// Whether the failure comes from the request itself rather than from a
    /// source, the store, or tocca, so a log can keep it below a warning
    #[must_use]
    pub const fn is_expected(self) -> bool {
        matches!(
            self,
            Self::InvalidRequest | Self::NotConfigured | Self::Config
        )
    }
}

impl fmt::Display for FailureKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Network => "network",
            Self::Timeout => "timeout",
            Self::RateLimited => "rate_limited",
            Self::Auth => "auth",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::Status(status) => return write!(formatter, "http_{status}"),
            Self::UnexpectedResponse => "unexpected_response",
            Self::Rejected => "rejected",
            Self::Config => "config",
            Self::NotConfigured => "not_configured",
            Self::InvalidRequest => "invalid_request",
            Self::Store => "store",
            Self::Internal => "internal",
            Self::Other => "other",
        };
        formatter.write_str(label)
    }
}
