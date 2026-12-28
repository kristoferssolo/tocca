#[cfg(feature = "github")]
use crate::sync::adapters::GitHubSource;
#[cfg(feature = "jira")]
use crate::sync::adapters::JiraSource;
use crate::{
    engine::WorkflowConfig,
    store::{Source, Store},
    sync::{
        ClockFn, DEFAULT_SOURCE_TIMEOUT, SyncService, SyncServiceInner,
        error::Result,
        refresh::RefreshSlot,
        snooze,
        source::{
            ContextSource, DraftFinisher, ErasedContextSource, ErasedDraftFinisher,
            ErasedReviewRequester, ErasedReviewSharer, ErasedTicketFetcher, ErasedTicketLinker,
            ErasedTicketTransitioner, ReviewRequester, ReviewSharer, TicketFetcher, TicketLinker,
            TicketTransitioner,
        },
        start::TicketMoves,
        state::{CachedInputs, RebuildConfig},
    },
};
use jiff::Timestamp;
use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};
use tokio::sync::{Mutex as AsyncMutex, watch};

/// Builder for configuring and initializing a [`SyncService`]
pub struct SyncServiceBuilder {
    store: Store,
    jira_projects: Vec<String>,
    workflow: WorkflowConfig,
    auto_settle_on_merge: bool,
    source_timeout: Duration,
    sources: BTreeMap<Source, Arc<dyn ErasedContextSource>>,
    ticket_transitioner: Option<Arc<dyn ErasedTicketTransitioner>>,
    ticket_linker: Option<Arc<dyn ErasedTicketLinker>>,
    ticket_fetcher: Option<Arc<dyn ErasedTicketFetcher>>,
    review_sharer: Option<Arc<dyn ErasedReviewSharer>>,
    draft_finisher: Option<Arc<dyn ErasedDraftFinisher>>,
    review_requester: Option<Arc<dyn ErasedReviewRequester>>,
    clock: Arc<ClockFn>,
}

impl SyncServiceBuilder {
    /// Start configuring a [`SyncService`] backed by `store`
    #[must_use]
    pub fn new(store: Store) -> Self {
        Self {
            store,
            jira_projects: Vec::new(),
            workflow: WorkflowConfig::default(),
            auto_settle_on_merge: true,
            source_timeout: DEFAULT_SOURCE_TIMEOUT,
            sources: BTreeMap::new(),
            ticket_transitioner: None,
            ticket_linker: None,
            ticket_fetcher: None,
            review_sharer: None,
            draft_finisher: None,
            review_requester: None,
            clock: Arc::new(Timestamp::now),
        }
    }

    /// Set the Jira project prefixes used to group pull requests and Slack threads
    #[must_use]
    pub fn jira_projects<I, S>(mut self, projects: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.jira_projects = projects.into_iter().map(Into::into).collect();
        self
    }

    /// Override the Jira workflow status names used by transition actions
    #[must_use]
    pub fn workflow(mut self, workflow: WorkflowConfig) -> Self {
        self.workflow = workflow;
        self
    }

    /// Choose whether a thread settles when its authored pull requests merge.
    /// Defaults to `true`.
    #[must_use]
    pub const fn auto_settle_on_merge(mut self, enabled: bool) -> Self {
        self.auto_settle_on_merge = enabled;
        self
    }

    /// Override the per-source timeout applied to fetches and remote actions
    #[must_use]
    pub const fn source_timeout(mut self, timeout: Duration) -> Self {
        self.source_timeout = timeout;
        self
    }

    /// Register a [`ContextSource`] adapter for its [`Source`]
    #[must_use]
    pub fn with_source<S>(mut self, source: S) -> Self
    where
        S: ContextSource + 'static,
    {
        self.sources.insert(source.source(), Arc::new(source));
        self
    }

    /// Register a [`TicketLinker`] for adding links and parents to tickets
    #[must_use]
    pub fn with_ticket_linker<L>(mut self, linker: L) -> Self
    where
        L: TicketLinker + 'static,
    {
        self.ticket_linker = Some(Arc::new(linker));
        self
    }

    /// Register a [`TicketFetcher`] that Jira refreshes use for the tickets
    /// the user added by hand
    #[must_use]
    pub fn with_ticket_fetcher<F>(mut self, fetcher: F) -> Self
    where
        F: TicketFetcher + 'static,
    {
        self.ticket_fetcher = Some(Arc::new(fetcher));
        self
    }

    /// Register a [`ReviewSharer`] for [`crate::domain::Action::ShareForReview`]
    #[must_use]
    pub fn with_review_sharer<R>(mut self, sharer: R) -> Self
    where
        R: ReviewSharer + 'static,
    {
        self.review_sharer = Some(Arc::new(sharer));
        self
    }

    /// Register a source that implements both [`ContextSource`] and [`TicketTransitioner`]
    #[must_use]
    pub fn with_jira_action_source<S>(mut self, source: S) -> Self
    where
        S: ContextSource + TicketTransitioner + 'static,
    {
        let shared = Arc::new(source);
        let context_source: Arc<dyn ErasedContextSource> = Arc::<S>::clone(&shared);
        self.sources.insert(shared.source(), context_source);
        self.ticket_transitioner = Some(shared);
        self
    }

    /// Register a source that implements both [`ContextSource`] and [`ReviewSharer`]
    #[must_use]
    pub fn with_slack_action_source<S>(mut self, source: S) -> Self
    where
        S: ContextSource + ReviewSharer + 'static,
    {
        let shared = Arc::new(source);
        let context_source: Arc<dyn ErasedContextSource> = Arc::<S>::clone(&shared);
        self.sources.insert(shared.source(), context_source);
        self.review_sharer = Some(shared);
        self
    }

    /// Register the built-in [`JiraSource`] for fetching, transitions, and
    /// links
    #[cfg(feature = "jira")]
    #[must_use]
    pub fn with_jira(mut self, jira: JiraSource) -> Self {
        let shared = Arc::new(jira);
        self.ticket_linker = Some(Arc::<JiraSource>::clone(&shared));
        self.ticket_fetcher = Some(Arc::<JiraSource>::clone(&shared));
        let context_source: Arc<dyn ErasedContextSource> = Arc::<JiraSource>::clone(&shared);
        self.sources
            .insert(ContextSource::source(&*shared), context_source);
        self.ticket_transitioner = Some(shared);
        self
    }

    /// Register a source that implements [`ContextSource`],
    /// [`DraftFinisher`], and [`ReviewRequester`]
    #[must_use]
    pub fn with_github_action_source<S>(mut self, source: S) -> Self
    where
        S: ContextSource + DraftFinisher + ReviewRequester + 'static,
    {
        let shared = Arc::new(source);
        let context_source: Arc<dyn ErasedContextSource> = Arc::<S>::clone(&shared);
        self.sources.insert(shared.source(), context_source);
        self.draft_finisher = Some(Arc::<S>::clone(&shared));
        self.review_requester = Some(shared);
        self
    }

    /// Register the built-in [`GitHubSource`] for fetching pull requests,
    /// marking drafts ready, and asking for reviews
    #[cfg(feature = "github")]
    #[must_use]
    pub fn with_github(self, github: GitHubSource) -> Self {
        self.with_github_action_source(github)
    }

    /// Override the wall clock used for timestamps and snooze evaluation
    #[must_use]
    pub fn with_clock<F>(mut self, clock: F) -> Self
    where
        F: Fn() -> Timestamp + Send + Sync + 'static,
    {
        self.clock = Arc::new(clock);
        self
    }

    /// Load the cached snapshot from `SQLite` and build initial threads with zero network calls
    ///
    /// # Errors
    ///
    /// Returns [`crate::sync::SyncError::Store`] if loading cached data from
    /// `SQLite` fails.
    pub async fn build(self) -> Result<SyncService> {
        let mut inputs = CachedInputs::load_from_store(&self.store).await?;
        let rebuild_config = RebuildConfig {
            jira_projects: self.jira_projects,
            workflow: self.workflow,
            auto_settle_on_merge: self.auto_settle_on_merge,
        };
        let initial = inputs.initial_snapshot(&rebuild_config, (self.clock)());
        let (watch_tx, _watch_rx) = watch::channel(initial);

        let inner = Arc::new(SyncServiceInner {
            store: self.store,
            rebuild_config,
            source_timeout: self.source_timeout,
            sources: self.sources,
            ticket_transitioner: self.ticket_transitioner,
            ticket_linker: self.ticket_linker,
            ticket_fetcher: self.ticket_fetcher,
            review_sharer: self.review_sharer,
            draft_finisher: self.draft_finisher,
            review_requester: self.review_requester,
            clock: self.clock,
            state: StdMutex::new(inputs),
            watch_tx,
            mutation_lock: AsyncMutex::new(()),
            refresh_lock: AsyncMutex::new(()),
            automatic_lock: AsyncMutex::new(()),
            refresh_slot: StdMutex::new(RefreshSlot::Idle),
            ticket_moves: StdMutex::new(TicketMoves::default()),
            maintained_threads_version: StdMutex::new(None),
        });
        snooze::spawn_expiry_task(&inner);

        Ok(SyncService { inner })
    }
}

impl fmt::Debug for SyncServiceBuilder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SyncServiceBuilder")
            .field("jira_projects", &self.jira_projects)
            .field("workflow", &self.workflow)
            .field("auto_settle_on_merge", &self.auto_settle_on_merge)
            .field("source_timeout", &self.source_timeout)
            .field("sources", &self.sources.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}
