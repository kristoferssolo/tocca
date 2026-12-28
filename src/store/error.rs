use crate::domain::Source;
use sqlx::migrate::MigrateError;
use std::io;
use thiserror::Error;

/// Errors returned by [`crate::store::Store`] operations
#[derive(Debug, Error)]
pub enum StoreError {
    /// Underlying `SQLite` or `sqlx` driver failure
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),

    /// Embedded migration failed to apply
    #[error("database migration failed: {0}")]
    Migration(#[from] MigrateError),

    /// Filesystem error while preparing the database directory
    #[error("filesystem error: {0}")]
    Io(#[from] io::Error),

    /// Failed to serialize or deserialize a cached context payload
    #[error("context JSON error: {0}")]
    Json(#[from] serde_json::Error),

    /// Stored timestamp text could not be parsed back into a `jiff::Timestamp`
    #[error("invalid stored timestamp for `{field}`: `{raw}`: {source}")]
    InvalidTimestamp {
        field: &'static str,
        raw: String,
        #[source]
        source: jiff::Error,
    },

    /// Stored mark discriminator was not recognized
    #[error("invalid stored mark kind: `{kind}`")]
    InvalidStoredMarkKind { kind: String },

    /// Stored source name was not recognized
    #[error("invalid stored source: `{raw}`")]
    InvalidStoredSource { raw: String },

    /// Context variant passed to snapshot replacement did not match the target source
    #[error("context of kind `{actual}` cannot be stored under source `{expected}`")]
    ContextSourceMismatch {
        expected: Source,
        actual: &'static str,
    },

    /// Pull request number exceeds `SQLite`'s signed 64-bit integer range
    #[error("pull request number {number} exceeds SQLite integer range")]
    PrNumberOutOfRange { number: u64 },

    /// Stored ticket key is not a valid Jira key
    #[error("invalid stored ticket key: `{raw}`")]
    InvalidStoredTicketKey { raw: String },

    /// Stored pull request number was negative
    #[error("invalid stored pull request number: {number}")]
    InvalidStoredPrNumber { number: i64 },
}

impl StoreError {
    /// What part of the store failed, safe to log where the message is not
    #[must_use]
    pub const fn category(&self) -> &'static str {
        match self {
            Self::Database(_) => "database",
            Self::Migration(_) => "migration",
            Self::Io(_) => "io",
            Self::Json(_) => "json",
            _ => "invalid_data",
        }
    }
}

/// Convenience result alias for store operations
pub type Result<T> = std::result::Result<T, StoreError>;
