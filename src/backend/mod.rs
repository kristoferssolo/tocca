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

pub use crate::backend::{
    attachments::AttachmentImages,
    connect::{Tokens, connect},
    shared::{Operation, Shared},
    standup::StandupError,
};
use crate::{
    api::{Inbox, LoadedDays},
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
use tokio::{spawn, sync::OnceCell, task};

/// Set in a debug build to browse the invented threads in [`crate::fixtures`]
/// instead of real data, without a config file or tokens
pub const FIXTURES_VAR: &str = "TOCCA_FIXTURES";

/// The desktop keyring may wait for an unlock prompt. Keep that wait off
/// the UI thread, and open the store on the worker that uses it.
async fn with_credentials<T: Send + 'static>(
    work: impl FnOnce(&dyn SecretStore) -> Result<T, SecretError> + Send + 'static,
) -> Result<T, SecretError> {
    refuse_in_tests();
    task::spawn_blocking(move || work(&*open_store()?))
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
    /// Configured flags for Jira, GitHub, and Slack in [`operations::SOURCES`] order
    configured: [bool; 3],
    /// The store the service writes to, kept open across a restart
    store: Store,
    database_path: PathBuf,
    setup: Vec<String>,
    standup: Box<StandupConfig>,
    /// How far back each source with a token loads finished work
    loaded: Vec<LoadedDays>,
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
    spawn(async { backends().await.restart(connect::restart).await })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::StandupId,
        bench,
        config::Config,
        domain::{Action, NewRelation, ThreadId, ThreadState, TicketKey},
        store::Source,
    };
    use claims::{assert_err, assert_ok, assert_some};
    use rstest::{fixture, rstest};
    use std::{
        assert_matches,
        hint::black_box,
        path::Path,
        sync::Arc,
        time::{Duration, Instant},
    };
    use tempfile::{TempDir, tempdir};
    use tokio::time;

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
        assert_matches!(
            assert_err!(backend.add_note(None, " \n\t").await),
            ApiError::BlankNote
        );
    }

    #[rstest]
    #[tokio::test]
    async fn a_blank_standup_keeps_the_saved_one(#[future(awt)] live: Fixture) {
        let backend = &live.backend;
        let saved = assert_ok!(
            backend
                .save_standup(StandupId(1), "  1. Shipped the export\n")
                .await
        );
        assert_eq!(saved.text, "1. Shipped the export");

        assert_matches!(
            assert_err!(backend.save_standup(saved.id, " \n").await),
            ApiError::BlankStandup
        );

        let Backend::Live(live) = backend else {
            panic!("expected a live backend");
        };
        let kept = assert_some!(assert_ok!(live.store.load_standup().await));
        assert_eq!(kept.text, saved.text);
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
            assert_err!(backend.standup_plan().await),
            ApiError::Fixtures
        );
        assert_eq!(backend.wait_for_next_change(0).await, None);
    }

    #[tokio::test]
    async fn relations_reject_keys_that_do_not_parse() {
        let forged: TicketKey = assert_ok!(serde_json::from_value(serde_json::json!(
            "../rest/api/3/myself"
        )));
        let valid = assert_some!(TicketKey::parse("OPS-7"));

        let error = assert_err!(
            Backend::Fixtures
                .add_relation(&valid, &NewRelation::ChildOf, &forged)
                .await
        );

        assert_matches!(error, ApiError::InvalidTicketKey(key) if key == forged.as_str());
    }

    #[rstest]
    #[case::path("../rest/api/3/myself", Some("../rest/api/3/myself"))]
    #[case::blank("  ", Some(""))]
    #[case::lowercase(" ops-7 ", None)]
    #[tokio::test]
    async fn added_tickets_validate_and_normalize_keys(
        #[case] typed: &str,
        #[case] invalid: Option<&str>,
    ) {
        let thread = ThreadId::from_stored("ticket:OPS-1".to_owned());

        let error = assert_err!(Backend::Fixtures.add_ticket(&thread, typed, true).await);

        match invalid {
            Some(shown) => assert_matches!(error, ApiError::InvalidTicketKey(key) if key == shown),
            None => assert_matches!(error, ApiError::Fixtures),
        }
    }

    #[tokio::test]
    #[ignore = "manual performance benchmark"]
    async fn benchmark_inbox_reads_500_contexts() {
        const ITERATIONS: usize = 500;

        let temp = assert_ok!(tempdir());
        let db_path = temp.path().join("tocca.sqlite3");
        let (jira, github, slack, at) = bench::contexts_500();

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

        println!("BENCHMARK_BACKEND_INBOX_500_CONTEXTS threads=200 json_bytes={json_bytes}");
        bench::print_stats("backend_inbox_ms", inbox_reads);
        bench::print_stats("inbox_json_roundtrip_ms", json_roundtrip);
    }
}
