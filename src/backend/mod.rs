//! The process-wide server state behind [`crate::api`].
//!
//! [`shared`] builds one [`Backend`] on first use from the config file, the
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
pub mod settings;
mod standup;

pub use crate::backend::{
    attachments::AttachmentImages,
    connect::{Tokens, connect},
    standup::StandupError,
};
use crate::{
    api::{Inbox, NoteAdded, SourceStatus, StandupDraft},
    config::{SecretError, SecretStore, StandupConfig, open_store},
    domain::{Action, Context, ContextStatus, LinkType, NewRelation, NoteId, ThreadId, TicketKey},
    failure::FailureKind,
    fixtures,
    sources::jira::JiraError,
    store::{Source, Store},
    sync::{InboxSnapshot, PollConfig, PollHandle, SyncError, SyncService},
};
use dioxus::{
    logger::tracing::{debug, error, warn},
    prelude::ServerFnError,
};
use jiff::Timestamp;
use std::{
    future,
    ops::Deref,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError, RwLock},
    time::Duration,
};
use thiserror::Error;
use tokio::{
    sync::{self as tokio_sync, OnceCell, watch},
    time,
};

/// Set in a debug build to browse the invented threads in [`crate::fixtures`]
/// instead of real data, without a config file or tokens
pub const FIXTURES_VAR: &str = "TOCCA_FIXTURES";

/// How long [`Shared::wait_for_change`] waits before answering unchanged
const LONG_POLL: Duration = Duration::from_secs(25);

/// Sources in the order the UI lists them
const SOURCES: [Source; 3] = [Source::Jira, Source::GitHub, Source::Slack];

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
    standup: StandupConfig,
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

/// The current backend and its replacements
#[derive(Debug)]
pub struct Shared {
    current: RwLock<Arc<Backend>>,
    /// The generation of the current backend, sent on every swap
    generation: watch::Sender<u64>,
    /// Held to read by each [`Operation`] and to write by a restart, so a
    /// restart waits for the operations running on the old backend, and
    /// operations asked for meanwhile run on the new one
    operations: tokio_sync::RwLock<()>,
}

/// The current backend, which no restart replaces while this lives
#[derive(Debug)]
pub struct Operation<'a> {
    backend: Arc<Backend>,
    _running: tokio_sync::RwLockReadGuard<'a, ()>,
}

impl Deref for Operation<'_> {
    type Target = Backend;

    fn deref(&self) -> &Backend {
        &self.backend
    }
}

impl Shared {
    #[must_use]
    pub fn new(backend: Backend) -> Self {
        let generation = backend.generation();
        Self {
            current: RwLock::new(Arc::new(backend)),
            generation: watch::Sender::new(generation),
            operations: tokio_sync::RwLock::new(()),
        }
    }

    /// The current backend, for an operation a restart waits for
    pub async fn operate(&self) -> Operation<'_> {
        let running = self.operations.read().await;
        Operation {
            backend: self.current(),
            _running: running,
        }
    }

    #[must_use]
    pub fn current(&self) -> Arc<Backend> {
        Arc::clone(&self.current.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Builds the next backend with `build`, given the current one and the
    /// next generation, and swaps it in, once operations on the current one
    /// finish. The old backend stops polling.
    ///
    /// # Errors
    ///
    /// Returns the message from `build` and keeps the current backend.
    pub async fn restart<F>(
        &self,
        build: impl FnOnce(Arc<Backend>, u64) -> F,
    ) -> Result<Inbox, String>
    where
        F: Future<Output = Result<Backend, String>>,
    {
        let _alone = self.operations.write().await;
        let old = self.current();
        let generation = self.generation.borrow().saturating_add(1);
        let next = Arc::new(build(Arc::clone(&old), generation).await?);
        old.stop_polling();
        let inbox = next.inbox();
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = next;
        self.generation.send_replace(generation);
        Ok(inbox)
    }

    /// Waits for an inbox newer than revision `since` of backend `generation`
    ///
    /// Returns the current inbox at once when the caller has an older
    /// backend's, and the new backend's inbox when one is swapped in.
    pub async fn next_change(&self, generation: u64, since: u64) -> Inbox {
        let mut swapped = self.generation.subscribe();
        let backend = self.current();
        if backend.generation() != generation {
            return backend.inbox();
        }
        let changed = async {
            match backend.wait_for_next_change(since).await {
                Some(inbox) => inbox,
                None => future::pending().await,
            }
        };
        tokio::select! {
            inbox = changed => inbox,
            _ = swapped.changed() => self.current().inbox(),
        }
    }

    /// Like [`Self::next_change`], but answers `None` after 25 seconds
    /// without a change, so a remote client never holds a request open
    /// indefinitely
    pub async fn wait_for_change(&self, generation: u64, since: u64) -> Option<Inbox> {
        time::timeout(LONG_POLL, self.next_change(generation, since))
            .await
            .ok()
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

impl Backend {
    fn live(&self) -> Result<&Live, ApiError> {
        match self {
            Self::Live(live) => Ok(live),
            Self::Unavailable { setup, .. } => Err(ApiError::Unavailable(setup.join("; "))),
            Self::Fixtures => Err(ApiError::Fixtures),
        }
    }

    /// See [`Inbox::generation`]
    #[must_use]
    pub const fn generation(&self) -> u64 {
        match self {
            Self::Live(live) => live.generation,
            Self::Unavailable { generation, .. } => *generation,
            Self::Fixtures => 0,
        }
    }

    /// The database a live backend uses
    #[must_use]
    pub fn database_path(&self) -> Option<&Path> {
        match self {
            Self::Live(live) => Some(&live.database_path),
            Self::Unavailable { .. } | Self::Fixtures => None,
        }
    }

    #[must_use]
    fn start_polling(self, config: PollConfig) -> Self {
        let Self::Live(live) = self else {
            return self;
        };
        *live.polling.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(live.service.start_polling(config));
        Self::Live(live)
    }

    /// Stops background polling and waits for a refresh already running to
    /// finish, so it cannot write to the store after a replacement reads it
    async fn finish_polling(&self) {
        let Self::Live(live) = self else {
            return;
        };
        let handle = live
            .polling
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(handle) = handle {
            handle.stop().await;
        }
    }

    /// Stops background polling; a refresh already running finishes
    fn stop_polling(&self) {
        if let Self::Live(live) = self {
            live.polling
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
        }
    }

    /// The current inbox
    #[must_use]
    pub fn inbox(&self) -> Inbox {
        match self {
            Self::Live(live) => live.inbox(&live.service.snapshot()),
            Self::Unavailable {
                setup,
                needs_config,
                generation,
            } => Inbox {
                setup: setup.clone(),
                needs_config: *needs_config,
                generation: *generation,
                ..Inbox::default()
            },
            Self::Fixtures => Inbox {
                threads: fixtures::threads(Timestamp::now())
                    .unwrap_or_default()
                    .into_iter()
                    .map(Arc::new)
                    .collect(),
                fixtures: true,
                mention_names: vec![fixtures::my_name()],
                ..Inbox::default()
            },
        }
    }

    /// Waits for an inbox newer than `since`. Returns `None` for non-live
    /// backends or when the sync service shuts down; [`Shared::next_change`]
    /// also wakes when a newer backend replaces this one.
    async fn wait_for_next_change(&self, since: u64) -> Option<Inbox> {
        let Self::Live(live) = self else {
            return None;
        };
        live.service
            .wait_for_change(since)
            .await
            .map(|snapshot| live.inbox(&snapshot))
    }

    /// Fetches every configured source now
    ///
    /// # Errors
    ///
    /// Fails without a live backend or when the store cannot be written.
    pub async fn refresh(&self) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let report = live.service.refresh().await?;
        Ok(live.inbox(&report.snapshot))
    }

    /// Hides `thread` until `until`
    ///
    /// # Errors
    ///
    /// Fails without a live backend or when the mark cannot be saved.
    pub async fn snooze(&self, thread: &ThreadId, until: Timestamp) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.snooze(thread, until).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Settles `thread`
    ///
    /// # Errors
    ///
    /// Fails without a live backend or when the mark cannot be saved.
    pub async fn settle(&self, thread: &ThreadId) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.settle(thread).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Puts `thread` in Waiting until `remind_at`, or without a deadline
    ///
    /// # Errors
    ///
    /// Fails without a live backend, when the thread is gone, or when the
    /// wait cannot be saved.
    pub async fn wait(
        &self,
        thread: &ThreadId,
        remind_at: Option<Timestamp>,
    ) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.wait(thread, remind_at).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Removes the snooze, settle, or waiting mark of `thread`
    ///
    /// # Errors
    ///
    /// Fails without a live backend or when the mark cannot be removed.
    pub async fn clear_mark(&self, thread: &ThreadId) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.clear_mark(thread).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Saves a note on `thread`, or as a thread of its own
    ///
    /// # Errors
    ///
    /// Fails for blank text, without a live backend, or when the note cannot
    /// be saved.
    pub async fn add_note(
        &self,
        thread: Option<&ThreadId>,
        text: &str,
    ) -> Result<NoteAdded, ApiError> {
        let text = note_text(text)?;
        let live = self.live()?;
        let note = live.service.add_note(thread, text).await?;
        Ok(NoteAdded {
            note,
            inbox: live.inbox(&live.service.snapshot()),
        })
    }

    /// Replaces the text of note `id`
    ///
    /// # Errors
    ///
    /// Fails for blank text, a missing note, without a live backend, or when
    /// the note cannot be saved.
    pub async fn edit_note(&self, id: &NoteId, text: &str) -> Result<Inbox, ApiError> {
        let text = note_text(text)?;
        let live = self.live()?;
        live.service
            .edit_note(id, text)
            .await?
            .ok_or(ApiError::NoteNotFound)?;
        Ok(live.inbox(&live.service.snapshot()))
    }

    /// Deletes note `id`
    ///
    /// # Errors
    ///
    /// Fails for a missing note, without a live backend, or when the note
    /// cannot be deleted.
    pub async fn delete_note(&self, id: &NoteId) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        if !live.service.delete_note(id).await? {
            return Err(ApiError::NoteNotFound);
        }
        Ok(live.inbox(&live.service.snapshot()))
    }

    /// Runs a one-click fix against its source
    ///
    /// # Errors
    ///
    /// Fails without a live backend, when the source is not configured, or
    /// when the source rejects the change.
    pub async fn perform_action(&self, action: &Action) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let outcome = live.service.perform_action(action).await?;
        Ok(live.inbox(&outcome.snapshot))
    }

    /// Sets or clears the hand-set status of the context with `context_key`
    ///
    /// # Errors
    ///
    /// Fails without a live backend, for a context that is gone, or when the
    /// status cannot be saved.
    pub async fn set_context_status(
        &self,
        context_key: &str,
        status: Option<ContextStatus>,
    ) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.set_context_status(context_key, status).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Takes up `thread`, moving its to-do tickets in Jira first
    ///
    /// # Errors
    ///
    /// Fails without a live backend, for a thread that is gone, when Jira
    /// rejects the move, or when a status cannot be saved.
    pub async fn start(&self, thread: &ThreadId) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.start(thread).await?;
        Ok(live.inbox(&snapshot))
    }

    /// The image attachment `id` as a `data:` URL. Only an image that a
    /// ticket in the inbox shows in place can be asked for.
    ///
    /// # Errors
    ///
    /// Fails without a live backend or Jira, for any other attachment, or
    /// when Jira does not send it.
    pub async fn jira_attachment(&self, id: &str) -> Result<String, ApiError> {
        let live = self.live()?;
        let images = live
            .attachments
            .as_ref()
            .ok_or(ApiError::JiraNotConfigured)?;
        let snapshot = live.service.snapshot();
        let attachment = snapshot
            .threads
            .iter()
            .flat_map(|thread| &thread.contexts)
            .filter_map(|context| match &context.context {
                Context::Ticket(ticket) => Some(&ticket.discussion.attachments),
                _ => None,
            })
            .flatten()
            .find(|attachment| attachment.id == id && attachment.shows_inline())
            .ok_or_else(|| ApiError::UnknownAttachment(id.to_owned()))?;
        images
            .data_url(attachment)
            .await
            .map_err(ApiError::Attachment)
    }

    /// The Jira site's issue link types
    ///
    /// # Errors
    ///
    /// Fails without a live backend or Jira, or when Jira does not answer.
    pub async fn jira_link_types(&self) -> Result<Vec<LinkType>, ApiError> {
        Ok(self.live()?.service.jira_link_types().await?)
    }

    /// Adds `relation` from ticket `key` to `other` in Jira, then refreshes
    /// Jira
    ///
    /// # Errors
    ///
    /// Fails without a live backend or Jira, when `other` is `key`, or when
    /// Jira refuses.
    pub async fn add_relation(
        &self,
        key: &TicketKey,
        relation: &NewRelation,
        other: &TicketKey,
    ) -> Result<Inbox, ApiError> {
        // Keys from a client are not validated on decoding, and they end up
        // in request paths.
        for ticket in [key, other] {
            if TicketKey::parse(ticket.as_str()).as_ref() != Some(ticket) {
                return Err(ApiError::InvalidTicketKey(ticket.to_string()));
            }
        }
        let live = self.live()?;
        let snapshot = live.service.add_relation(key, relation, other).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Adds the ticket `key`, as the user typed it, to the work item
    /// `thread`. With `link`, also links the item's ticket to it in Jira.
    ///
    /// # Errors
    ///
    /// Fails for a key that does not parse, without a live backend or Jira,
    /// when the work item is gone or already has the ticket, or when Jira
    /// does not return the ticket or refuses the link.
    pub async fn add_ticket(
        &self,
        thread: &ThreadId,
        key: &str,
        link: bool,
    ) -> Result<Inbox, ApiError> {
        // The key ends up in JQL and request paths
        let key = key.trim();
        let parsed = TicketKey::parse(&key.to_ascii_uppercase())
            .ok_or_else(|| ApiError::InvalidTicketKey(key.to_owned()))?;
        let live = self.live()?;
        let snapshot = live.service.add_ticket(thread, &parsed, link).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Moves the context with `context_key` into the work item `thread`, or
    /// into a work item of its own for `None`
    ///
    /// # Errors
    ///
    /// Fails without a live backend, when the context or work item is gone,
    /// or when the placement cannot be saved.
    pub async fn move_context(
        &self,
        context_key: &str,
        thread: Option<&ThreadId>,
    ) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.move_context(context_key, thread).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Takes back how the user placed the context with `context_key`
    ///
    /// # Errors
    ///
    /// Fails without a live backend or when the placement cannot be removed.
    pub async fn clear_placement(&self, context_key: &str) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.clear_placement(context_key).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Marks each context in `seen` read through the activity the user saw
    ///
    /// # Errors
    ///
    /// Fails without a live backend or when the reads cannot be saved.
    pub async fn mark_read(&self, seen: &[(String, Option<Timestamp>)]) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.mark_read(seen).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Marks the contexts with `context_keys` unread
    ///
    /// # Errors
    ///
    /// Fails without a live backend or when the marks cannot be saved.
    pub async fn mark_unread(&self, context_keys: &[String]) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.mark_unread(context_keys).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Drafts a standup update from the current threads with the Claude CLI
    ///
    /// # Errors
    ///
    /// Fails without a live backend or when the CLI gives no usable reply.
    pub async fn draft_standup(&self) -> Result<StandupDraft, ApiError> {
        let live = self.live()?;
        let claude = standup::claude(&live.standup);
        let snapshot = live.service.snapshot();
        let draft = standup::draft(
            &snapshot.threads,
            &live.standup,
            Timestamp::now(),
            |prompt| async move { claude.run(&prompt).await },
        )
        .await?;
        Ok(draft)
    }
}

fn note_text(text: &str) -> Result<&str, ApiError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ApiError::BlankNote);
    }
    Ok(text)
}

impl Live {
    fn inbox(&self, snapshot: &InboxSnapshot) -> Inbox {
        let sources = SOURCES
            .into_iter()
            .map(|source| {
                let state = snapshot.sync_states.get(&source);
                SourceStatus {
                    name: source_name(source).to_owned(),
                    configured: self.service.is_source_configured(source),
                    last_synced_at: state.and_then(|state| state.last_synced_at),
                    last_error: state.and_then(|state| state.last_error.clone()),
                }
            })
            .collect();
        Inbox {
            generation: self.generation,
            revision: snapshot.revision,
            threads: Arc::clone(&snapshot.threads),
            sources,
            setup: self.setup.clone(),
            needs_config: false,
            fixtures: false,
            mention_names: self.mention_names.clone(),
        }
    }
}

const fn source_name(source: Source) -> &'static str {
    match source {
        Source::Jira => "Jira",
        Source::GitHub => "GitHub",
        Source::Slack => "Slack",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::Config,
        domain::{
            ChannelKind, Checks, Context, Discussion, Message, Person, PrRole, PrState,
            PullRequest, Relations, ReviewDecision, SlackThread, Staging, StatusCategory,
            ThreadState, Ticket, TicketKey,
        },
        store::Store,
    };
    use claims::{assert_err, assert_ok, assert_some};
    use rstest::{fixture, rstest};
    use std::{assert_matches, hint::black_box, path::Path, time::Instant};
    use tempfile::{TempDir, tempdir};

    struct Fixture {
        backend: Backend,
        _temp: TempDir,
    }

    /// A live backend with an empty store and no source tokens
    #[fixture]
    async fn live() -> Fixture {
        let temp = assert_ok!(tempdir());
        let example =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config/minimal.toml");
        let mut config = assert_ok!(Config::load(Some(&example)));
        config.database_path = temp.path().join("tocca.sqlite3");
        let backend = connect(config, Tokens::default()).await;
        assert_matches!(backend, Backend::Live(_));
        Fixture {
            backend,
            _temp: temp,
        }
    }

    fn refused_by_jira() -> ApiError {
        ApiError::Sync(SyncError::ActionFailed {
            source: Source::Jira,
            error: JiraError::Unauthorized(crate::sources::jira::JiraErrorBody {
                error_messages: vec!["SECRET-BODY-MARKER".to_owned()],
                ..Default::default()
            })
            .into(),
        })
    }

    fn unsaved() -> ApiError {
        ApiError::Sync(SyncError::Store(Arc::new(crate::store::StoreError::Io(
            std::io::Error::other("SECRET-PATH-MARKER"),
        ))))
    }

    #[rstest]
    #[case::user_input(|| ApiError::InvalidTicketKey("SECRET-INPUT-MARKER".to_owned()), "DEBUG", "invalid_request")]
    #[case::source_refusal(refused_by_jira, " WARN", "auth")]
    #[case::store(unsaved, "ERROR", "store")]
    fn failed_requests_log_the_operation_and_kind_only(
        #[case] error: fn() -> ApiError,
        #[case] level: &str,
        #[case] failure: &str,
    ) {
        let (_guard, logs) = crate::logging::capture();

        let client_error = failed("perform_action")(error());

        assert!(
            client_error.to_string().contains("SECRET"),
            "the UI still sees it"
        );
        let lines = logs.lines_with("Request failed");
        assert_eq!(lines.len(), 1, "{}", logs.text());
        let expected = format!(
            "{level} tocca::backend: Request failed operation=perform_action failure={failure}"
        );
        assert!(lines[0].contains(&expected), "{expected}\n{}", lines[0]);
        assert!(!logs.text().contains("SECRET"), "{}", logs.text());
    }

    #[rstest]
    #[tokio::test]
    async fn standalone_notes_become_threads_that_can_be_snoozed(#[future(awt)] live: Fixture) {
        let backend = &live.backend;
        let added = assert_ok!(backend.add_note(None, "  Ask Dace about QA data ").await);
        assert_eq!(added.note.text, "Ask Dace about QA data");
        let thread = assert_some!(added.inbox.threads.first()).id.clone();
        assert_eq!(thread, ThreadId::for_note(&added.note.id));

        let until = assert_ok!("2030-01-01T09:00:00Z".parse());
        let snoozed = assert_ok!(backend.snooze(&thread, until).await);
        assert_eq!(
            assert_some!(snoozed.threads.first()).state,
            ThreadState::Snoozed { until }
        );
        assert!(snoozed.revision > added.inbox.revision);

        let cleared = assert_ok!(backend.clear_mark(&thread).await);
        assert_eq!(
            assert_some!(cleared.threads.first()).state,
            ThreadState::Inbox
        );
    }

    #[rstest]
    #[tokio::test]
    async fn editing_and_deleting_notes(#[future(awt)] live: Fixture) {
        let backend = &live.backend;
        let added = assert_ok!(backend.add_note(None, "First").await);

        let edited = assert_ok!(backend.edit_note(&added.note.id, "Second").await);
        assert_eq!(assert_some!(edited.threads.first()).title, "Second");

        let deleted = assert_ok!(backend.delete_note(&added.note.id).await);
        assert!(deleted.threads.is_empty());
        assert_matches!(
            assert_err!(backend.delete_note(&added.note.id).await),
            ApiError::NoteNotFound
        );
        assert_matches!(
            assert_err!(backend.edit_note(&added.note.id, "Third").await),
            ApiError::NoteNotFound
        );
    }

    #[rstest]
    #[case::empty("")]
    #[case::whitespace(" \n\t")]
    #[tokio::test]
    async fn blank_notes_are_rejected(#[future(awt)] live: Fixture, #[case] text: &str) {
        assert_matches!(
            assert_err!(live.backend.add_note(None, text).await),
            ApiError::BlankNote
        );
    }

    #[rstest]
    #[tokio::test]
    async fn waiting_returns_at_once_when_the_caller_is_behind(#[future(awt)] live: Fixture) {
        let added = assert_ok!(live.backend.add_note(None, "Note").await);
        let shared = Shared::new(live.backend);
        let inbox = assert_some!(shared.wait_for_change(0, 0).await);
        assert_eq!(inbox.revision, added.inbox.revision);
        assert_eq!(inbox.threads.len(), 1);
    }

    #[rstest]
    #[tokio::test]
    async fn waiting_returns_none_after_idle_timeout(#[future(awt)] live: Fixture) {
        let rev = live.backend.inbox().revision;
        let shared = Shared::new(live.backend);
        time::pause();
        let outcome = shared.wait_for_change(0, rev).await;
        assert_eq!(outcome, None);
    }

    fn unavailable(generation: u64, setup: &str) -> Backend {
        Backend::Unavailable {
            setup: vec![setup.to_owned()],
            needs_config: true,
            generation,
        }
    }

    #[tokio::test]
    async fn a_restart_wakes_waiters_with_the_new_backend() {
        let shared = Arc::new(Shared::new(unavailable(0, "No config file")));
        let waiter = tokio::spawn({
            let shared = Arc::clone(&shared);
            async move { shared.next_change(0, 0).await }
        });
        tokio::task::yield_now().await;

        let restarted = assert_ok!(
            shared
                .restart(|old, generation| async move {
                    assert_eq!(old.generation(), 0);
                    Ok(unavailable(generation, "No token"))
                })
                .await
        );

        assert_eq!(restarted.generation, 1);
        assert_eq!(restarted.setup, ["No token"]);
        assert_eq!(assert_ok!(waiter.await), restarted);
        assert_eq!(shared.current().generation(), 1);
    }

    #[tokio::test]
    async fn a_restart_waits_for_running_operations() {
        let shared = Arc::new(Shared::new(unavailable(0, "No config file")));
        let running = shared.operate().await;
        let restart = tokio::spawn({
            let shared = Arc::clone(&shared);
            async move {
                shared
                    .restart(|_, generation| async move { Ok(unavailable(generation, "No token")) })
                    .await
            }
        });
        tokio::task::yield_now().await;

        let blocked = time::timeout(Duration::from_millis(50), shared.operate())
            .await
            .is_err();
        assert!(blocked, "an operation started during the restart");
        assert_eq!(running.generation(), 0);
        assert!(!restart.is_finished());

        drop(running);
        assert_ok!(assert_ok!(restart.await));
        assert_eq!(shared.operate().await.generation(), 1);
    }

    #[tokio::test]
    async fn a_caller_with_an_older_backend_gets_the_current_one_at_once() {
        let shared = Shared::new(unavailable(3, "No token"));
        let inbox = shared.next_change(2, 40).await;
        assert_eq!(inbox.generation, 3);
        assert_eq!(inbox.setup, ["No token"]);
    }

    #[rstest]
    #[tokio::test]
    async fn a_failed_restart_keeps_the_backend_running(#[future(awt)] live: Fixture) {
        assert_ok!(live.backend.add_note(None, "Note").await);
        let shared = Shared::new(live.backend);

        let error = assert_err!(
            shared
                .restart(|_, _| async { Err("Invalid config".to_owned()) })
                .await
        );

        assert_eq!(error, "Invalid config");
        let current = shared.current();
        assert_matches!(&*current, Backend::Live(_));
        assert_eq!(current.inbox().threads.len(), 1);
    }

    #[rstest]
    #[tokio::test]
    async fn unconfigured_sources_report_their_state(#[future(awt)] live: Fixture) {
        let inbox = live.backend.inbox();
        let names = inbox
            .sources
            .iter()
            .map(|source| (source.name.as_str(), source.configured))
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [("Jira", false), ("GitHub", false), ("Slack", false)]
        );

        let action = Action::TransitionTicket {
            key: assert_some!(TicketKey::parse("ORB-1")),
            to_status: "In review".to_owned(),
        };
        let error = assert_err!(live.backend.perform_action(&action).await);
        assert_matches!(
            error,
            ApiError::Sync(SyncError::SourceNotConfigured(Source::Jira))
        );
    }

    #[tokio::test]
    async fn an_unavailable_backend_explains_why() {
        let backend = Backend::Unavailable {
            setup: vec!["No config file".to_owned(), "No token".to_owned()],
            needs_config: true,
            generation: 0,
        };
        let inbox = backend.inbox();
        assert_eq!(inbox.setup, ["No config file", "No token"]);
        assert!(inbox.needs_config);
        let error = assert_err!(backend.settle(&ThreadId::from_stored("x".to_owned())).await);
        assert_eq!(
            error.to_string(),
            "tocca is not set up: No config file; No token"
        );
    }

    #[tokio::test]
    async fn fixtures_are_read_only() {
        let backend = Backend::Fixtures;
        let inbox = backend.inbox();
        assert!(inbox.fixtures);
        assert_some!(inbox.threads.first());
        assert_matches!(
            assert_err!(backend.add_note(None, "Note").await),
            ApiError::Fixtures
        );
        assert_matches!(
            assert_err!(backend.draft_standup().await),
            ApiError::Fixtures
        );
        assert_eq!(backend.wait_for_next_change(0).await, None);
    }

    #[rstest]
    #[case::path("../rest/api/3/myself")]
    #[case::lowercase("ops-7")]
    #[tokio::test]
    async fn relations_reject_keys_that_do_not_parse(#[case] forged: &str) {
        let forged: TicketKey = assert_ok!(serde_json::from_value(serde_json::json!(forged)));
        let valid = assert_some!(TicketKey::parse("OPS-7"));

        let error = assert_err!(
            Backend::Fixtures
                .add_relation(&valid, &NewRelation::ChildOf, &forged)
                .await
        );

        assert_matches!(error, ApiError::InvalidTicketKey(key) if key == forged.as_str());
    }

    #[rstest]
    #[case::path("../rest/api/3/myself", "../rest/api/3/myself")]
    #[case::jql(" OPS-7) OR key in (OPS-8 ", "OPS-7) OR key in (OPS-8")]
    #[case::blank("  ", "")]
    #[tokio::test]
    async fn added_tickets_reject_keys_that_do_not_parse(#[case] typed: &str, #[case] shown: &str) {
        let thread = ThreadId::from_stored("ticket:OPS-1".to_owned());

        let error = assert_err!(Backend::Fixtures.add_ticket(&thread, typed, true).await);

        assert_matches!(error, ApiError::InvalidTicketKey(key) if key == shown);
    }

    #[tokio::test]
    async fn added_tickets_accept_lowercase_keys() {
        let thread = ThreadId::from_stored("ticket:OPS-1".to_owned());

        let error = assert_err!(
            Backend::Fixtures
                .add_ticket(&thread, " ops-7 ", false)
                .await
        );

        assert_matches!(error, ApiError::Fixtures);
    }

    fn bench_contexts_500() -> (Vec<Context>, Vec<Context>, Vec<Context>, Timestamp) {
        let at: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
        let jira = (1_u32..=150)
            .map(|idx| {
                Context::Ticket(Ticket {
                    key: TicketKey::parse(&format!("OPS-{idx}")).expect("valid key"),
                    summary: format!("Harden background sync retry queue batch #{idx}"),
                    status: "In Progress".to_owned(),
                    category: StatusCategory::InProgress,
                    url: format!("https://jira.example.test/browse/OPS-{idx}"),
                    updated_at: at,
                    discussion: Discussion::default(),
                    relations: Relations::default(),
                    not_mine: false,
                    unavailable: None,
                })
            })
            .collect();
        let github = (1_u64..=150)
            .map(|idx| {
                Context::PullRequest(PullRequest {
                    repo: "acme/backend-service".to_owned(),
                    number: idx,
                    title: format!("OPS-{idx}: Tighten idempotency checks for webhook ingest"),
                    url: format!("https://github.example.test/acme/backend-service/pull/{idx}"),
                    description: String::new(),
                    author: Person {
                        id: format!("dev-{idx}"),
                        name: format!("Developer {idx}"),
                    },
                    role: if idx.is_multiple_of(2) {
                        PrRole::Author
                    } else {
                        PrRole::Reviewer { requested: true }
                    },
                    state: PrState::Open,
                    checks: Checks::Passing,
                    review: ReviewDecision::Pending,
                    unanswered: vec![Message {
                        author: Person {
                            id: "rev-1".to_owned(),
                            name: "Reviewer 1".to_owned(),
                        },
                        from_me: false,
                        text: "Should we cap retries when upstream returns 429?".to_owned(),
                        at,
                        url: Some(format!(
                            "https://github.example.test/acme/backend-service/pull/{idx}#r1"
                        )),
                        mentions_me: false,
                    }],
                    reviewed_at: None,
                    ticket: TicketKey::parse(&format!("OPS-{idx}")),
                    updated_at: at,
                    merged_at: None,
                    head_branch: String::new(),
                    base_branch: String::new(),
                    staging: Staging::Untracked,
                })
            })
            .collect();
        let slack = (1_u32..=200)
            .map(|idx| {
                Context::Slack(SlackThread {
                    skipped: 0,
                    channel_id: format!("C01OPS{idx:03}"),
                    channel_name: "backend-ops".to_owned(),
                    kind: ChannelKind::Channel,
                    thread_ts: format!("171257{idx:04}.000100"),
                    permalink: format!(
                        "https://slack.example.test/archives/C01OPS{idx:03}/p171257{idx:04}000100"
                    ),
                    messages: (1_u32..=3)
                        .map(|msg| Message {
                            author: Person {
                                id: format!("U{msg:04}"),
                                name: format!("Teammate {msg}"),
                            },
                            from_me: msg == 2,
                            text: format!("Rollout status for OPS-{idx} message {msg}"),
                            at,
                            url: None,
                            mentions_me: false,
                        })
                        .collect(),
                    ticket: TicketKey::parse(&format!("OPS-{idx}")),
                })
            })
            .collect();
        (jira, github, slack, at)
    }

    #[tokio::test]
    #[ignore = "manual performance benchmark"]
    async fn benchmark_inbox_reads_500_contexts() {
        const ITERATIONS: usize = 500;

        let temp = assert_ok!(tempdir());
        let db_path = temp.path().join("tocca.sqlite3");
        let (jira, github, slack, at) = bench_contexts_500();

        {
            let store = assert_ok!(Store::open(&db_path).await);
            assert_ok!(store.save_sync_snapshot(Source::Jira, &jira, at).await);
            assert_ok!(store.save_sync_snapshot(Source::GitHub, &github, at).await);
            assert_ok!(store.save_sync_snapshot(Source::Slack, &slack, at).await);
            store.close().await;
        }

        let example =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config/minimal.toml");
        let mut config = assert_ok!(Config::load(Some(&example)));
        config.database_path = db_path;
        let backend = connect(config, Tokens::default()).await;

        let mut inbox_reads = Vec::with_capacity(ITERATIONS);
        let mut json_roundtrip = Vec::with_capacity(100);
        let mut json_bytes = 0_usize;

        for _ in 0..20 {
            black_box(backend.inbox());
        }
        for _ in 0..ITERATIONS {
            let start = Instant::now();
            let inbox = backend.inbox();
            inbox_reads.push(start.elapsed());
            assert_eq!(inbox.threads.len(), 200);
            black_box(inbox);
        }
        let sample = backend.inbox();
        for _ in 0..100 {
            let start = Instant::now();
            let encoded = assert_ok!(serde_json::to_vec(&sample));
            json_bytes = encoded.len();
            let decoded: Inbox = assert_ok!(serde_json::from_slice(&encoded));
            json_roundtrip.push(start.elapsed());
            assert_eq!(decoded.threads.len(), 200);
        }

        let print = |label: &str, mut samples: Vec<Duration>| {
            samples.sort_unstable();
            let count = u32::try_from(samples.len()).expect("fits u32");
            let total_ms: f64 = samples.iter().map(|d| d.as_secs_f64() * 1000.0).sum();
            let min_ms = samples[0].as_secs_f64() * 1000.0;
            let p50_ms = samples[samples.len() / 2].as_secs_f64() * 1000.0;
            let p95_ms = samples[samples.len().saturating_mul(95) / 100].as_secs_f64() * 1000.0;
            let mean_ms = total_ms / f64::from(count);
            println!("{label}: min={min_ms:.4} p50={p50_ms:.4} p95={p95_ms:.4} mean={mean_ms:.4}");
        };
        println!("BENCHMARK_BACKEND_INBOX_500_CONTEXTS threads=200 json_bytes={json_bytes}");
        print("backend_inbox_ms", inbox_reads);
        print("inbox_json_roundtrip_ms", json_roundtrip);
    }
}
