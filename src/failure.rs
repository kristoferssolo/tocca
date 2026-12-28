//! Failure categories that are safe to log.

/// Why an operation failed, without any text from the failure itself
///
/// Logs record this instead of the error: error messages can carry response
/// bodies, request URLs, or ticket and message text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
#[strum(serialize_all = "snake_case")]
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
    #[strum(to_string = "http_{0}")]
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
    #[cfg(feature = "server")]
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
