//! Server-side sync service coordinating external sources, local storage,
//! in-memory thread rebuilds, background polling, and change notifications.
//!
//! [`SyncService`] loads the last known snapshot from [`Store`] at startup
//! without making any network calls, keeps the latest inputs in memory so
//! rebuilds do not re-read `SQLite`, and publishes immutable
//! <code>Arc<[InboxSnapshot]></code> values over a [`tokio::sync::watch`]
//! channel.

mod actions;
mod adapters;
mod automatic;
mod builder;
mod error;
mod links;
mod local;
mod placements;
mod polling;
mod reads;
mod refresh;
mod snooze;
mod source;
mod start;
mod state;

#[cfg(feature = "github")]
pub use crate::sync::adapters::{
    DEFAULT_GITHUB_MERGED_WITHIN_DAYS, GitHubSource, GitHubSourceConfig,
};
#[cfg(feature = "jira")]
pub use crate::sync::adapters::{DEFAULT_JIRA_DONE_WITHIN_DAYS, JiraSource};
pub use crate::sync::{
    actions::ActionOutcome,
    builder::SyncServiceBuilder,
    error::{Result, SourceError, SyncError},
    polling::{PollConfig, PollHandle},
    source::{
        ContextSource, PullRequestRef, ReviewSharer, SharePullRequest, SourceFetch, TicketFetcher,
        TicketLinker, TicketTransitioner,
    },
    state::{InboxSnapshot, InboxSubscription},
};
use crate::{
    store::{Source, Store},
    sync::{
        refresh::RefreshSlot,
        source::{
            ErasedContextSource, ErasedReviewSharer, ErasedTicketFetcher, ErasedTicketLinker,
            ErasedTicketTransitioner,
        },
        start::TicketMoves,
        state::{CachedInputs, RebuildConfig},
    },
};
use jiff::Timestamp;
use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, Mutex as StdMutex, PoisonError},
    time::Duration,
};
use tokio::sync::{Mutex as AsyncMutex, watch};

/// Default per-source timeout applied to fetches and remote actions
pub const DEFAULT_SOURCE_TIMEOUT: Duration = Duration::from_secs(30);

type ClockFn = dyn Fn() -> Timestamp + Send + Sync;

/// Result of refreshing one external source
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceOutcome {
    Succeeded {
        context_count: usize,
        shared_pr_count: usize,
    },
    Failed {
        error: String,
        retry_after: Option<Duration>,
    },
}

/// Summary of a refresh run across one or more sources
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshReport {
    pub outcomes: BTreeMap<Source, SourceOutcome>,
    pub snapshot: Arc<InboxSnapshot>,
}

impl RefreshReport {
    /// Return true when every attempted source succeeded
    #[must_use]
    pub fn all_succeeded(&self) -> bool {
        self.outcomes
            .values()
            .all(|outcome| matches!(outcome, SourceOutcome::Succeeded { .. }))
    }

    /// Return true when at least one attempted source failed
    #[must_use]
    pub fn has_errors(&self) -> bool {
        !self.all_succeeded()
    }

    /// Longest rate-limit retry hint across failed sources, if any
    #[must_use]
    pub fn max_retry_after(&self) -> Option<Duration> {
        self.outcomes
            .values()
            .filter_map(|outcome| match outcome {
                SourceOutcome::Failed { retry_after, .. } => *retry_after,
                SourceOutcome::Succeeded { .. } => None,
            })
            .max()
    }
}

/// Cheaply cloneable handle to the server-side inbox sync service
#[derive(Clone)]
pub struct SyncService {
    inner: Arc<SyncServiceInner>,
}

struct SyncServiceInner {
    store: Store,
    rebuild_config: RebuildConfig,
    source_timeout: Duration,
    sources: BTreeMap<Source, Arc<dyn ErasedContextSource>>,
    ticket_transitioner: Option<Arc<dyn ErasedTicketTransitioner>>,
    ticket_linker: Option<Arc<dyn ErasedTicketLinker>>,
    ticket_fetcher: Option<Arc<dyn ErasedTicketFetcher>>,
    review_sharer: Option<Arc<dyn ErasedReviewSharer>>,
    clock: Arc<ClockFn>,
    state: StdMutex<CachedInputs>,
    watch_tx: watch::Sender<Arc<InboxSnapshot>>,
    mutation_lock: AsyncMutex<()>,
    refresh_lock: AsyncMutex<()>,
    automatic_lock: AsyncMutex<()>,
    refresh_slot: StdMutex<RefreshSlot>,
    ticket_moves: StdMutex<TicketMoves>,
}

impl SyncServiceInner {
    fn current_snapshot(&self) -> Arc<InboxSnapshot> {
        Arc::clone(&self.watch_tx.borrow())
    }

    fn mutate_and_rebuild(&self, mutate: impl FnOnce(&mut CachedInputs)) -> Arc<InboxSnapshot> {
        let now = (self.clock)();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        mutate(&mut state);
        state.rebuild_and_publish(&self.rebuild_config, now, &self.watch_tx)
    }
}

impl SyncService {
    /// Create a [`SyncServiceBuilder`] backed by `store`
    #[must_use]
    pub fn builder(store: Store) -> SyncServiceBuilder {
        SyncServiceBuilder::new(store)
    }

    /// Return the latest [`InboxSnapshot`] without cloning thread vectors
    #[must_use]
    pub fn snapshot(&self) -> Arc<InboxSnapshot> {
        self.inner.current_snapshot()
    }

    /// Subscribe to snapshot revisions for streaming or change-driven UI updates
    #[must_use]
    pub fn subscribe(&self) -> InboxSubscription {
        InboxSubscription::new(self.inner.watch_tx.subscribe())
    }

    /// Wait until a snapshot newer than `since_revision` is published
    ///
    /// Returns immediately if the current snapshot already has
    /// `revision > since_revision`, or returns `None` if the service shuts down.
    pub async fn wait_for_change(&self, since_revision: u64) -> Option<Arc<InboxSnapshot>> {
        let mut rx = self.inner.watch_tx.subscribe();
        loop {
            let current = Arc::clone(&rx.borrow_and_update());
            if current.revision > since_revision {
                return Some(current);
            }
            rx.changed().await.ok()?;
        }
    }

    /// Fetch all configured sources concurrently, persist snapshots, rebuild, and notify
    ///
    /// Concurrent calls to `refresh` coalesce into the single in-flight run.
    /// Automatic ticket transitions then run once each, and the report
    /// carries the snapshot that follows them.
    ///
    /// # Errors
    ///
    /// Returns [`SyncError::Store`] if local `SQLite` persistence fails.
    /// Per-source network or API failures are recorded in `sync_state` and
    /// returned in [`RefreshReport::outcomes`]. A failed automatic transition
    /// is recorded as a Jira error in `sync_state`.
    pub async fn refresh(&self) -> Result<RefreshReport> {
        let report = self.inner.refresh_all_coalesced().await?;
        self.apply_automatic_after(report).await
    }

    /// Refresh a single configured `source` without fetching other sources,
    /// then apply automatic ticket transitions as [`Self::refresh`] does
    ///
    /// # Errors
    ///
    /// Returns [`SyncError::SourceNotConfigured`] if `source` was not
    /// registered, or [`SyncError::Store`] if `SQLite` persistence fails.
    pub async fn refresh_source(&self, source: Source) -> Result<RefreshReport> {
        if !self.inner.sources.contains_key(&source) {
            return Err(SyncError::SourceNotConfigured(source));
        }
        let report = self.inner.refresh_selected(&[source]).await?;
        self.apply_automatic_after(report).await
    }

    /// Re-evaluate derived threads against the current clock (for example, to expire snoozes)
    #[must_use]
    pub fn rebuild(&self) -> Arc<InboxSnapshot> {
        self.inner.mutate_and_rebuild(|_| {})
    }

    /// List the external sources registered with this service
    #[must_use]
    pub fn configured_sources(&self) -> Vec<Source> {
        self.inner.sources.keys().copied().collect()
    }

    /// Return whether `source` is registered with this service
    #[must_use]
    pub fn is_source_configured(&self, source: Source) -> bool {
        self.inner.sources.contains_key(&source)
    }

    async fn refresh_sources(&self, sources: &[Source]) -> Result<RefreshReport> {
        let report = self.inner.refresh_selected(sources).await?;
        self.apply_automatic_after(report).await
    }
}

impl fmt::Debug for SyncService {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SyncService")
            .field("sources", &self.configured_sources())
            .field("revision", &self.snapshot().revision)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        Checks, Context, Discussion, Mark, Person, PrRole, PrState, PullRequest, Relations,
        ReviewDecision, Staging, StatusCategory, ThreadId, ThreadState, Ticket, TicketKey,
    };
    use claims::{assert_ok, assert_some, assert_some_eq};
    use std::{
        future::{Future, ready},
        sync::atomic::{AtomicUsize, Ordering},
    };
    use tempfile::tempdir;
    use tokio::{spawn, task};

    fn ts(raw: &str) -> Timestamp {
        assert_ok!(raw.parse())
    }

    struct MustNotFetchSource {
        source: Source,
        calls: Arc<AtomicUsize>,
    }

    impl ContextSource for MustNotFetchSource {
        fn source(&self) -> Source {
            self.source
        }

        fn fetch(&self) -> impl Future<Output = std::result::Result<SourceFetch, SourceError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            ready(Ok(SourceFetch::default()))
        }
    }

    fn sample_ticket_and_pr(key: &TicketKey, at: Timestamp) -> (Context, Context) {
        let ticket = Context::Ticket(Ticket {
            key: key.clone(),
            summary: "Startup snapshot ticket".to_owned(),
            status: "In review".to_owned(),
            category: StatusCategory::InProgress,
            url: format!("https://jira.example.test/browse/{key}"),
            updated_at: at,
            discussion: Discussion::default(),
            relations: Relations::default(),
            not_mine: false,
            unavailable: None,
        });
        let pr = Context::PullRequest(PullRequest {
            repo: "acme/api".to_owned(),
            number: 12,
            title: format!("{key}: Implement startup cache"),
            url: "https://github.example.test/acme/api/pull/12".to_owned(),
            description: String::new(),
            author: Person {
                id: "me".to_owned(),
                name: "Me".to_owned(),
            },
            role: PrRole::Author,
            state: PrState::Open,
            checks: Checks::Passing,
            review: ReviewDecision::Pending,
            unanswered: Vec::new(),
            reviewed_at: None,
            ticket: Some(key.clone()),
            updated_at: at,
            merged_at: None,
            head_branch: String::new(),
            base_branch: String::new(),
            staging: Staging::Untracked,
        });
        (ticket, pr)
    }

    #[tokio::test]
    async fn builds_startup_snapshot_from_store_without_network_calls() {
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let at = ts("2026-12-11T09:00:00Z");
        let snooze_until = ts("2026-12-11T15:00:00Z");
        let key = assert_some!(TicketKey::parse("OPS-77"));
        let ticket_thread = ThreadId::for_ticket(&key);
        let (ticket, pr) = sample_ticket_and_pr(&key, at);

        assert_ok!(store.save_sync_snapshot(Source::Jira, &[ticket], at).await);
        assert_ok!(store.save_sync_snapshot(Source::GitHub, &[pr], at).await);
        assert_ok!(
            store
                .set_mark(
                    &ticket_thread,
                    Mark::Snoozed {
                        until: snooze_until,
                    },
                )
                .await
        );
        assert_ok!(store.mark_pr_shared("acme/api", 12, at).await);
        assert_ok!(
            store
                .create_note(Some(&ticket_thread), "Local reminder", at)
                .await
        );

        let network_calls = Arc::new(AtomicUsize::new(0));
        let service = assert_ok!(
            SyncService::builder(store)
                .jira_projects(["OPS"])
                .with_clock(move || at)
                .with_source(MustNotFetchSource {
                    source: Source::Jira,
                    calls: Arc::clone(&network_calls),
                })
                .with_source(MustNotFetchSource {
                    source: Source::GitHub,
                    calls: Arc::clone(&network_calls),
                })
                .build()
                .await
        );

        assert_eq!(network_calls.load(Ordering::SeqCst), 0);

        let snapshot = service.snapshot();
        assert_eq!(snapshot.revision, 0);
        assert_eq!(snapshot.threads.len(), 1);
        assert_eq!(snapshot.threads[0].id, ticket_thread);
        assert_eq!(snapshot.threads[0].contexts.len(), 3);
        assert_eq!(snapshot.threads[0].actions, Vec::new());
        assert_eq!(
            snapshot.threads[0].state,
            ThreadState::Snoozed {
                until: snooze_until,
            }
        );
        assert_some_eq!(
            snapshot
                .sync_states
                .get(&Source::Jira)
                .and_then(|state| state.last_synced_at),
            at
        );
    }

    #[tokio::test]
    async fn wait_for_change_notifies_once_per_change_and_returns_immediately_when_behind() {
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let at = ts("2026-12-11T10:00:00Z");

        let service = assert_ok!(
            SyncService::builder(store)
                .with_clock(move || at)
                .build()
                .await
        );
        let waiter = spawn({
            let service = service.clone();
            async move { service.wait_for_change(0).await }
        });
        task::yield_now().await;

        assert_ok!(service.add_note(None, "First standalone note").await);
        let received = assert_some!(assert_ok!(waiter.await));
        assert_eq!(received.revision, 1);
        assert_eq!(received.threads.len(), 1);

        // Asking for changes since revision 0 now returns immediately with revision 1.
        let immediate = assert_some!(service.wait_for_change(0).await);
        assert_eq!(immediate.revision, 1);
    }
}
