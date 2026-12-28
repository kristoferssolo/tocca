use crate::{
    domain::Source,
    engine::WorkflowConfig,
    store::Store,
    sync::{
        ClockFn, DEFAULT_SOURCE_TIMEOUT, SyncService, SyncServiceInner,
        adapters::JiraSource,
        error::Result,
        refresh::RefreshSlot,
        snooze,
        source::{
            ContextSource, PullRequestEditor, ReviewSharer, TicketFetcher, TicketLinker,
            TicketTransitioner,
        },
        start::TicketMoves,
        state::{CachedInputs, RebuildConfig},
    },
};
use jiff::Timestamp;
use std::{
    collections::BTreeMap,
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
    sources: BTreeMap<Source, Arc<dyn ContextSource>>,
    ticket_transitioner: Option<Arc<dyn TicketTransitioner>>,
    ticket_linker: Option<Arc<dyn TicketLinker>>,
    ticket_fetcher: Option<Arc<dyn TicketFetcher>>,
    review_sharer: Option<Arc<dyn ReviewSharer>>,
    pull_request_editor: Option<Arc<dyn PullRequestEditor>>,
    clock: Arc<ClockFn>,
}

impl SyncServiceBuilder {
    pub(super) fn new(store: Store) -> Self {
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
            pull_request_editor: None,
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

    /// Register a source that implements both [`ContextSource`] and [`ReviewSharer`]
    #[must_use]
    pub fn with_slack_action_source(
        mut self,
        source: impl ContextSource + ReviewSharer + 'static,
    ) -> Self {
        let shared = Arc::new(source);
        self.sources.insert(shared.source(), shared.clone());
        self.review_sharer = Some(shared);
        self
    }

    /// Register the built-in [`JiraSource`] for fetching, transitions, and
    /// links
    #[must_use]
    pub fn with_jira(mut self, jira: JiraSource) -> Self {
        let shared = Arc::new(jira);
        self.ticket_linker = Some(shared.clone());
        self.ticket_fetcher = Some(shared.clone());
        self.sources.insert(shared.source(), shared.clone());
        self.ticket_transitioner = Some(shared);
        self
    }

    /// Register a source that fetches pull requests, marks drafts ready, and
    /// asks for reviews
    #[must_use]
    pub fn with_github(mut self, source: impl ContextSource + PullRequestEditor + 'static) -> Self {
        let shared = Arc::new(source);
        self.sources.insert(shared.source(), shared.clone());
        self.pull_request_editor = Some(shared);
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
            pull_request_editor: self.pull_request_editor,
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

#[cfg(test)]
impl SyncServiceBuilder {
    /// Override the per-source timeout applied to fetches and remote actions
    #[must_use]
    pub const fn source_timeout(mut self, timeout: Duration) -> Self {
        self.source_timeout = timeout;
        self
    }

    /// Register a [`ContextSource`] adapter for its [`Source`]
    #[must_use]
    pub fn with_source(mut self, source: impl ContextSource + 'static) -> Self {
        self.sources.insert(source.source(), Arc::new(source));
        self
    }

    /// Register a [`TicketLinker`] for adding links and parents to tickets
    #[must_use]
    pub fn with_ticket_linker(mut self, linker: impl TicketLinker + 'static) -> Self {
        self.ticket_linker = Some(Arc::new(linker));
        self
    }

    /// Register a [`TicketFetcher`] that Jira refreshes use for the tickets
    /// the user added by hand
    #[must_use]
    pub fn with_ticket_fetcher(mut self, fetcher: impl TicketFetcher + 'static) -> Self {
        self.ticket_fetcher = Some(Arc::new(fetcher));
        self
    }

    /// Register a [`ReviewSharer`] for [`crate::domain::Action::ShareForReview`]
    #[must_use]
    pub fn with_review_sharer(mut self, sharer: impl ReviewSharer + 'static) -> Self {
        self.review_sharer = Some(Arc::new(sharer));
        self
    }

    /// Register a source that implements both [`ContextSource`] and [`TicketTransitioner`]
    #[must_use]
    pub fn with_jira_action_source(
        mut self,
        source: impl ContextSource + TicketTransitioner + 'static,
    ) -> Self {
        let shared = Arc::new(source);
        self.sources.insert(shared.source(), shared.clone());
        self.ticket_transitioner = Some(shared);
        self
    }

    /// Override the wall clock used for timestamps and snooze evaluation
    #[must_use]
    pub fn with_clock(mut self, clock: impl Fn() -> Timestamp + Send + Sync + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }
}
