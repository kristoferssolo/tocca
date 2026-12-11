//! The process-wide server state behind [`crate::api`].
//!
//! [`shared`] builds one [`Backend`] on first use from the config file, the
//! login Keychain, and the local store, then starts background polling. A
//! missing config file, token, or database does not stop the UI: the backend
//! keeps the problem as a setup message for the UI to show, and a source
//! without a token simply never syncs.

mod connect;
mod standup;

use std::time::Duration;

use jiff::Timestamp;
use thiserror::Error;
use tokio::sync::OnceCell;

use crate::api::{Inbox, NoteAdded, SourceStatus, StandupDraft};
pub use crate::backend::connect::{Tokens, connect};
pub use crate::backend::standup::StandupError;
use crate::config::StandupConfig;
use crate::domain::{Action, NoteId, ThreadId};
use crate::fixtures;
use crate::store::Source;
use crate::sync::{InboxSnapshot, PollConfig, PollHandle, SyncError, SyncService};

/// Set in a debug build to browse the invented threads in [`crate::fixtures`]
/// instead of real data, without a config file or tokens
pub const FIXTURES_VAR: &str = "TOCCA_FIXTURES";

/// How long [`Backend::wait_for_change`] waits before answering unchanged
const LONG_POLL: Duration = Duration::from_secs(25);

/// Sources in the order the UI lists them
const SOURCES: [Source; 3] = [Source::Jira, Source::GitHub, Source::Slack];

/// What the server functions work against
#[derive(Debug)]
pub enum Backend {
    Live(Live),
    /// The config file or the store could not be loaded
    Unavailable {
        setup: Vec<String>,
    },
    /// Read-only fixture threads for UI development
    Fixtures,
}

/// A running sync service and what the UI needs to know about its setup
#[derive(Debug)]
pub struct Live {
    service: SyncService,
    setup: Vec<String>,
    standup: StandupConfig,
    /// Keeps the background poller alive; dropping it stops polling
    polling: Option<PollHandle>,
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
    #[error(transparent)]
    Sync(#[from] SyncError),
    #[error(transparent)]
    Standup(#[from] StandupError),
}

/// The backend for this process, built and started on first use
pub async fn shared() -> &'static Backend {
    static BACKEND: OnceCell<Backend> = OnceCell::const_new();
    BACKEND.get_or_init(connect::start).await
}

impl Backend {
    fn live(&self) -> Result<&Live, ApiError> {
        match self {
            Self::Live(live) => Ok(live),
            Self::Unavailable { setup } => Err(ApiError::Unavailable(setup.join("; "))),
            Self::Fixtures => Err(ApiError::Fixtures),
        }
    }

    #[must_use]
    fn start_polling(self, config: PollConfig) -> Self {
        let Self::Live(mut live) = self else {
            return self;
        };
        live.polling = Some(live.service.start_polling(config));
        Self::Live(live)
    }

    /// The current inbox
    #[must_use]
    pub fn inbox(&self) -> Inbox {
        match self {
            Self::Live(live) => live.inbox(&live.service.snapshot()),
            Self::Unavailable { setup } => Inbox {
                setup: setup.clone(),
                ..Inbox::default()
            },
            Self::Fixtures => Inbox {
                threads: fixtures::threads(Timestamp::now()).unwrap_or_default(),
                fixtures: true,
                ..Inbox::default()
            },
        }
    }

    /// Waits up to 25 seconds for an inbox newer than `since`, then returns
    /// the current one
    pub async fn wait_for_change(&self, since: u64) -> Inbox {
        let Self::Live(live) = self else {
            tokio::time::sleep(LONG_POLL).await;
            return self.inbox();
        };
        match tokio::time::timeout(LONG_POLL, live.service.wait_for_change(since)).await {
            Ok(Some(snapshot)) => live.inbox(&snapshot),
            Ok(None) | Err(_) => self.inbox(),
        }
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

    /// Removes the snooze or settle mark of `thread`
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
        let configured = self.service.configured_sources();
        let sources = SOURCES
            .into_iter()
            .map(|source| {
                let state = snapshot.sync_states.get(&source);
                SourceStatus {
                    name: source_name(source).to_owned(),
                    configured: configured.contains(&source),
                    last_synced_at: state.and_then(|state| state.last_synced_at),
                    last_error: state.and_then(|state| state.last_error.clone()),
                }
            })
            .collect();
        Inbox {
            revision: snapshot.revision,
            threads: snapshot.threads.clone(),
            sources,
            setup: self.setup.clone(),
            fixtures: false,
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
    use std::assert_matches;
    use std::path::Path;

    use claims::{assert_err, assert_ok, assert_some};
    use rstest::{fixture, rstest};
    use tempfile::TempDir;

    use super::*;
    use crate::config::Config;
    use crate::domain::ThreadState;

    struct Fixture {
        backend: Backend,
        _temp: TempDir,
    }

    /// A live backend with an empty store and no source tokens
    #[fixture]
    async fn live() -> Fixture {
        let temp = assert_ok!(tempfile::tempdir());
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
        assert_eq!(deleted.threads, []);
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
        let backend = &live.backend;
        let added = assert_ok!(backend.add_note(None, "Note").await);
        let inbox = backend.wait_for_change(0).await;
        assert_eq!(inbox.revision, added.inbox.revision);
        assert_eq!(inbox.threads.len(), 1);
    }

    #[rstest]
    #[tokio::test]
    async fn unconfigured_sources_report_their_state(#[future(awt)] live: Fixture) {
        let inbox = live.backend.inbox();
        let names: Vec<(&str, bool)> = inbox
            .sources
            .iter()
            .map(|source| (source.name.as_str(), source.configured))
            .collect();
        assert_eq!(
            names,
            [("Jira", false), ("GitHub", false), ("Slack", false)]
        );

        let action = Action::TransitionTicket {
            key: assert_some!(crate::domain::TicketKey::parse("ORB-1")),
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
        };
        assert_eq!(backend.inbox().setup, ["No config file", "No token"]);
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
    }
}
