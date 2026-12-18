//! The process-wide server state behind [`crate::api`].
//!
//! [`shared()`] builds one [`Backend`] on first use from the config file, the
//! platform credential store, and the local store, then starts background
//! polling. A missing config file, token, or database does not stop the UI:
//! the backend keeps the problem as a setup message for the UI to show, and a
//! source without a token simply never syncs.
//!
//! Saving settings or a token builds a new [`Backend`] and swaps it in with
//! the next generation number, so callers always get the latest one and
//! waiters wake up to it.

mod attachments;
mod connect;
mod operations;
pub mod settings;
mod shared;
mod standup;
#[cfg(test)]
mod tests;

pub use crate::backend::{
    attachments::AttachmentImages,
    connect::{Tokens, connect},
    shared::{Operation, Shared},
    standup::StandupError,
};
use crate::{
    api::Inbox,
    config::{SecretError, SecretStore, StandupConfig, open_store},
    failure::FailureKind,
    sources::jira::JiraError,
    store::Store,
    sync::{PollHandle, SyncError, SyncService},
};
use dioxus::{
    logger::tracing::{debug, error, warn},
    prelude::ServerFnError,
};
use jiff::Timestamp;
use std::{path::PathBuf, sync::Mutex};
use thiserror::Error;
use tokio::sync::OnceCell;

/// Set in a debug build to browse the invented threads in [`crate::fixtures`]
/// instead of real data, without a config file or tokens
pub const FIXTURES_VAR: &str = "TOCCA_FIXTURES";

/// The desktop keyring may wait for an unlock prompt. Keep that wait off
/// the UI thread, and open the store on the worker that uses it.
async fn with_credentials<T: Send + 'static>(
    work: impl FnOnce(&dyn SecretStore) -> Result<T, SecretError> + Send + 'static,
) -> Result<T, SecretError> {
    refuse_in_tests();
    tokio::task::spawn_blocking(move || work(&*open_store()?))
        .await
        .map_err(|_| SecretError::Interrupted)?
}

/// What the server functions work against
#[derive(Debug)]
pub enum Backend {
    Live(Live),
    /// The config file or the store could not be loaded
    Unavailable {
        setup: Vec<String>,
        /// The config file is missing or invalid, so the UI opens Settings
        needs_config: bool,
        generation: u64,
    },
    /// Read-only fixture threads for UI development
    Fixtures,
}

/// A running sync service and what the UI needs to know about its setup
#[derive(Debug)]
pub struct Live {
    service: SyncService,
    /// The store the service writes to, kept open across a restart
    store: Store,
    database_path: PathBuf,
    setup: Vec<String>,
    standup: Box<StandupConfig>,
    mention_names: Vec<String>,
    /// Jira attachment images, when Jira is set up
    attachments: Option<Box<AttachmentImages>>,
    /// Keeps the background poller alive; taking it out stops polling
    polling: Mutex<Option<PollHandle>>,
    /// Which [`Backend`] of this process this is, see [`Inbox::generation`]
    generation: u64,
}

/// Why a server function could not do what was asked
#[derive(Debug, Error)]
pub enum ApiError {
    #[error("tocca is not set up: {0}")]
    Unavailable(String),
    #[error("fixture threads cannot be changed")]
    Fixtures,
    #[error("a note needs some text")]
    BlankNote,
    #[error("a standup needs some text")]
    BlankStandup,
    #[error("the note no longer exists")]
    NoteNotFound,
    #[error("{0:?} is not a ticket key")]
    InvalidTicketKey(String),
    #[error("Jira is not set up")]
    JiraNotConfigured,
    #[error("no ticket in the inbox shows the image {0:?}")]
    UnknownAttachment(String),
    #[error("could not load the image from Jira: {0}")]
    Attachment(#[source] JiraError),
    #[error(transparent)]
    Sync(#[from] SyncError),
    #[error(transparent)]
    Standup(#[from] StandupError),
}

impl ApiError {
    /// What kind of failure this is, safe to log where the message is not
    #[must_use]
    pub fn failure_kind(&self) -> FailureKind {
        match self {
            Self::Unavailable(_) => FailureKind::Config,
            Self::Fixtures
            | Self::BlankNote
            | Self::BlankStandup
            | Self::NoteNotFound
            | Self::InvalidTicketKey(_)
            | Self::UnknownAttachment(_) => FailureKind::InvalidRequest,
            Self::JiraNotConfigured => FailureKind::NotConfigured,
            Self::Attachment(error) => error.failure_kind(),
            Self::Sync(error) => error.failure_kind(),
            Self::Standup(_) => FailureKind::Other,
        }
    }
}

/// Logs that the server function `operation` failed, by kind of failure
/// only, and turns the error into the one its caller sees
///
/// Failures the user caused or can see in the inbox, such as a blank note,
/// log at debug level; source failures warn; store and internal failures
/// are errors.
pub fn failed(operation: &'static str) -> impl FnOnce(ApiError) -> ServerFnError {
    move |api_error| {
        let kind = api_error.failure_kind();
        if kind.is_expected() {
            debug!(operation = %operation, failure = %kind, "Request failed");
        } else if matches!(kind, FailureKind::Store | FailureKind::Internal) {
            error!(operation = %operation, failure = %kind, "Request failed");
        } else {
            warn!(operation = %operation, failure = %kind, "Request failed");
        }
        ServerFnError::new(api_error)
    }
}

/// Fails a unit test that reaches for the real backend or credential store,
/// which would read the user's config file and stored tokens, write tokens,
/// or open their database. Tests build the backends and stores they need.
#[cfg(test)]
fn refuse_in_tests() {
    panic!("a test reached the real backend or credential store");
}

#[cfg(not(test))]
const fn refuse_in_tests() {}

/// The backends of this process, the first built and started on first use
///
/// Generations count from the time the process started, so a web client
/// that outlived an earlier server process never takes this one's backend
/// for an older one.
pub async fn backends() -> &'static Shared {
    static SHARED: OnceCell<Shared> = OnceCell::const_new();
    refuse_in_tests();
    SHARED
        .get_or_init(|| async {
            let started = u64::try_from(Timestamp::now().as_millisecond()).unwrap_or(0);
            Shared::new(connect::start(started).await)
        })
        .await
}

/// The current backend, which a restart replaces only once the returned
/// operation ends
///
/// Never ask for it again while holding one: a restart waiting in between
/// would wait forever.
pub async fn shared() -> Operation<'static> {
    backends().await.operate().await
}

/// Rebuilds the backend from the config file and the stored tokens, keeping
/// the open store, and swaps it in. Returns the new backend's inbox.
///
/// # Errors
///
/// Returns why the config file cannot be loaded while a working backend
/// runs; that backend then keeps running.
pub async fn restart() -> Result<Inbox, String> {
    // Its own task, so a client that gives up on the request cannot cancel
    // a restart halfway, after the old backend stopped polling.
    tokio::spawn(async { backends().await.restart(connect::restart).await })
        .await
        .map_err(|error| {
            error!("The restart task ended without an answer");
            format!("the restart failed: {error}")
        })?
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}
