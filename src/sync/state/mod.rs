mod mutations;
mod reconcile;

use crate::{
    domain::{
        Context, ContextMark, Mark, Placement, ReadState, Thread, ThreadId, ThreadState, TicketKey,
        Wait,
    },
    engine::{Input, WorkflowConfig, build_threads},
    store::{Source, Store, SyncState},
    sync::{error::Result, source::PullRequestRef},
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
    sync::Arc,
};
use tokio::sync::watch;

/// Immutable snapshot of derived threads and per-source sync status
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxSnapshot {
    /// Monotonically increasing revision number, starting at 0 at startup
    pub revision: u64,
    /// Derived threads sorted newest-first, shared via [`Arc`] so API and UI reads avoid deep clones
    pub threads: Arc<[Arc<Thread>]>,
    /// Persisted sync status for each source that has synced or failed
    pub sync_states: HashMap<Source, SyncState>,
}

/// Cheap subscription handle that yields new [`InboxSnapshot`] revisions
///
/// Backed by [`tokio::sync::watch`], so slow consumers never lag or queue
/// stale snapshots and reads clone only an [`Arc`].
#[derive(Debug)]
pub struct InboxSubscription {
    rx: watch::Receiver<Arc<InboxSnapshot>>,
}

impl InboxSubscription {
    pub(super) const fn new(rx: watch::Receiver<Arc<InboxSnapshot>>) -> Self {
        Self { rx }
    }

    /// Read the latest snapshot without waiting, marking it as seen
    #[must_use]
    pub fn current(&mut self) -> Arc<InboxSnapshot> {
        Arc::clone(&self.rx.borrow_and_update())
    }

    /// Wait until a newer snapshot revision is published and return it
    ///
    /// Returns `None` once the owning [`crate::sync::SyncService`] is dropped.
    pub async fn next_change(&mut self) -> Option<Arc<InboxSnapshot>> {
        self.rx.changed().await.ok()?;
        Some(Arc::clone(&self.rx.borrow_and_update()))
    }

    /// Report whether a newer snapshot is ready to be read
    #[must_use]
    pub fn has_changed(&self) -> bool {
        self.rx.has_changed().unwrap_or(false)
    }

    /// Unwrap the underlying watch receiver for direct use in `tokio::select!`
    #[must_use]
    pub fn into_watch_receiver(self) -> watch::Receiver<Arc<InboxSnapshot>> {
        self.rx
    }
}

#[derive(Debug, Clone)]
pub(super) struct RebuildConfig {
    pub jira_projects: Vec<String>,
    pub workflow: WorkflowConfig,
    pub auto_settle_on_merge: bool,
}

#[derive(Debug)]
pub(super) enum AppliedSourceUpdate {
    Succeeded {
        source: Source,
        /// `None` when fetched contexts are identical to the already-cached ones
        contexts: Option<Vec<Context>>,
        shared_prs: Vec<PullRequestRef>,
        synced_at: Timestamp,
    },
    Failed {
        source: Source,
        error: String,
    },
}

/// In-memory mirror of the store's inputs so rebuilds never re-read SQLite
#[derive(Debug)]
pub(super) struct CachedInputs {
    contexts: Vec<Context>,
    marks: HashMap<ThreadId, Mark>,
    waits: HashMap<ThreadId, Wait>,
    /// Waits a rebuild saw lapse, with when each was set, until the store
    /// forgets them. They leave `waits` at once, so a later return to how
    /// the item was cannot revive them.
    lapsed_waits: Vec<(ThreadId, Timestamp)>,
    context_marks: HashMap<String, ContextMark>,
    shared_for_review: HashSet<ThreadId>,
    auto_transitions: HashMap<TicketKey, Timestamp>,
    placements: HashMap<String, Placement>,
    reads: ReadState,
    sync_states: HashMap<Source, SyncState>,
    dirty_threads: bool,
}

impl CachedInputs {
    /// Load all startup inputs from SQLite on one connection without any network call
    pub(super) async fn load_from_store(store: &Store) -> Result<Self> {
        let loaded = store.load_startup_snapshot().await?;

        let mut contexts =
            Vec::with_capacity(loaded.contexts.len().saturating_add(loaded.notes.len()));
        contexts.extend(loaded.contexts);
        contexts.extend(loaded.notes.into_iter().map(Context::Note));

        let shared_for_review = loaded
            .shared_prs
            .into_keys()
            .map(|(repo, number)| ThreadId::for_shared_pull_request(&repo, number))
            .collect();

        Ok(Self {
            contexts,
            marks: loaded.marks,
            waits: loaded.waits,
            lapsed_waits: Vec::new(),
            context_marks: loaded.context_marks,
            shared_for_review,
            auto_transitions: loaded.auto_transitions,
            placements: loaded.placements,
            reads: loaded.reads,
            sync_states: loaded.sync_states,
            dirty_threads: false,
        })
    }

    /// The tickets the user added by hand, which Jira refreshes read, in key
    /// order so unchanged results compare equal
    pub(super) fn added_ticket_keys(&self) -> Vec<TicketKey> {
        let mut keys = self
            .placements
            .iter()
            .filter(|(_, placement)| placement.added_at.is_some())
            .filter_map(|(key, _)| TicketKey::parse(key.strip_prefix("ticket:")?))
            .collect::<Vec<_>>();
        keys.sort_unstable_by(|a, b| a.as_str().cmp(b.as_str()));
        keys
    }

    /// Derive the current sorted thread list from in-memory inputs
    pub(super) fn build_threads(&self, config: &RebuildConfig, now: Timestamp) -> Vec<Thread> {
        let jira_projects = config
            .jira_projects
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        build_threads(
            &Input {
                contexts: &self.contexts,
                marks: &self.marks,
                waits: &self.waits,
                context_marks: &self.context_marks,
                shared_for_review: &self.shared_for_review,
                jira_projects: &jira_projects,
                workflow: &config.workflow,
                auto_transitions: &self.auto_transitions,
                auto_settle_on_merge: config.auto_settle_on_merge,
                placements: &self.placements,
                reads: &self.reads,
            },
            now,
        )
    }

    /// Build the initial revision-0 snapshot
    pub(super) fn initial_snapshot(
        &mut self,
        config: &RebuildConfig,
        now: Timestamp,
    ) -> Arc<InboxSnapshot> {
        let threads = self.build_threads(config, now);
        self.note_lapsed_waits(&threads);
        Arc::new(InboxSnapshot {
            revision: 0,
            threads: threads.into_iter().map(Arc::new).collect(),
            sync_states: self.sync_states.clone(),
        })
    }

    /// Moves each wait whose item is present in `threads` without it, which
    /// means it no longer holds, from `waits` to `lapsed_waits`. Items that
    /// are not present keep their waits, as their source may be down.
    fn note_lapsed_waits(&mut self, threads: &[Thread]) {
        if self.waits.is_empty() {
            return;
        }
        for thread in threads.iter().filter(|thread| thread.waiting.is_none()) {
            if let Some(wait) = self.waits.remove(&thread.id) {
                self.lapsed_waits.push((thread.id.clone(), wait.at));
            }
        }
    }

    /// Rebuild and publish a new snapshot only if observable state changed
    ///
    /// Unchanged threads reuse their prior [`Arc<Thread>`] so downstream UI
    /// diffs can short-circuit via pointer equality.
    pub(super) fn rebuild_and_publish(
        &mut self,
        config: &RebuildConfig,
        now: Timestamp,
        watch_tx: &watch::Sender<Arc<InboxSnapshot>>,
    ) -> Arc<InboxSnapshot> {
        let previous = Arc::clone(&watch_tx.borrow());
        if !self.dirty_threads && self.snooze_state_unchanged(&previous.threads, now) {
            if previous.sync_states == self.sync_states {
                return previous;
            }
            let next = Arc::new(InboxSnapshot {
                revision: previous.revision.saturating_add(1),
                threads: Arc::clone(&previous.threads),
                sync_states: self.sync_states.clone(),
            });
            watch_tx.send_replace(Arc::clone(&next));
            return next;
        }

        let built = self.build_threads(config, now);
        self.note_lapsed_waits(&built);
        self.dirty_threads = false;
        let mut reused = Vec::with_capacity(built.len());
        let mut prev_by_id: Option<HashMap<&ThreadId, &Arc<Thread>>> = None;
        let mut threads_unchanged = previous.threads.len() == built.len();
        for (index, thread) in built.into_iter().enumerate() {
            if let Some(prev) = previous.threads.get(index)
                && prev.id == thread.id
            {
                if **prev == thread {
                    reused.push(Arc::clone(prev));
                } else {
                    threads_unchanged = false;
                    reused.push(Arc::new(thread));
                }
                continue;
            }
            threads_unchanged = false;
            let map = prev_by_id.get_or_insert_with(|| {
                let mut by_id = HashMap::with_capacity(previous.threads.len());
                for existing in previous.threads.iter() {
                    by_id.insert(&existing.id, existing);
                }
                by_id
            });
            match map.get(&thread.id) {
                Some(existing) if ***existing == thread => reused.push(Arc::clone(existing)),
                _ => reused.push(Arc::new(thread)),
            }
        }
        if previous.sync_states == self.sync_states && threads_unchanged {
            return previous;
        }
        let threads: Arc<[Arc<Thread>]> = if threads_unchanged {
            Arc::clone(&previous.threads)
        } else {
            Arc::from(reused)
        };
        let next = Arc::new(InboxSnapshot {
            revision: previous.revision.saturating_add(1),
            threads,
            sync_states: self.sync_states.clone(),
        });
        watch_tx.send_replace(Arc::clone(&next));
        next
    }

    /// Whether no snooze ended and no wait reminder fell due since
    /// `previous` was built
    fn snooze_state_unchanged(&self, previous: &[Arc<Thread>], now: Timestamp) -> bool {
        let any_snooze = self
            .marks
            .values()
            .any(|mark| matches!(mark, Mark::Snoozed { .. }));
        let any_reminder = self.waits.values().any(|wait| wait.remind_at.is_some());
        if !any_snooze && !any_reminder {
            return true;
        }
        previous.iter().all(|thread| {
            let reminder_due = thread.state == ThreadState::Waiting
                && thread
                    .waiting
                    .and_then(|waiting| waiting.remind_at)
                    .is_some_and(|remind_at| remind_at <= now);
            !reminder_due
                && match (thread.state, self.marks.get(&thread.id)) {
                    (ThreadState::Snoozed { until }, _) => until > now,
                    (_, Some(Mark::Snoozed { until })) => *until <= now,
                    _ => true,
                }
        })
    }

    /// Return true when cached contexts for `source` already equal `incoming`
    pub(super) fn contexts_match(&self, source: Source, incoming: &[Context]) -> bool {
        self.contexts
            .iter()
            .filter(|context| context_source(context) == Some(source))
            .eq(incoming.iter())
    }

    /// Return true when `(repo, number)` is already recorded in `shared_for_review`
    pub(super) fn is_pr_shared(&self, repo: &str, number: u64, key_buf: &mut String) -> bool {
        if self.shared_for_review.is_empty() {
            return false;
        }
        key_buf.clear();
        let _ = write!(key_buf, "pr:{repo}#{number}");
        key_buf.make_ascii_lowercase();
        self.shared_for_review.contains(key_buf.as_str())
    }

    /// Apply a batch of per-source refresh outcomes in one pass without cloning unchanged sources
    pub(super) fn apply_refresh_updates(&mut self, updates: Vec<AppliedSourceUpdate>) {
        let mut replaced_mask: u8 = 0;
        let mut incoming_count: usize = 0;

        for update in &updates {
            if let AppliedSourceUpdate::Succeeded {
                source,
                contexts: Some(contexts),
                ..
            } = update
            {
                replaced_mask |= source_bit(*source);
                incoming_count = incoming_count.saturating_add(contexts.len());
            }
        }

        if replaced_mask != 0 {
            self.dirty_threads = true;
            self.contexts.retain(|context| {
                context_source(context)
                    .is_none_or(|source| (replaced_mask & source_bit(source)) == 0)
            });
            self.contexts.reserve(incoming_count);
        }

        for update in updates {
            match update {
                AppliedSourceUpdate::Succeeded {
                    source,
                    contexts,
                    shared_prs,
                    synced_at,
                } => {
                    if let Some(contexts) = contexts {
                        self.contexts.extend(contexts);
                    }
                    if !shared_prs.is_empty() {
                        self.dirty_threads = true;
                    }
                    for pr in shared_prs {
                        self.shared_for_review.insert(pr.to_thread_id());
                    }
                    self.sync_states.insert(
                        source,
                        SyncState {
                            last_synced_at: Some(synced_at),
                            last_error: None,
                        },
                    );
                }
                AppliedSourceUpdate::Failed { source, error } => {
                    let last_synced_at = self
                        .sync_states
                        .get(&source)
                        .and_then(|state| state.last_synced_at);
                    self.sync_states.insert(
                        source,
                        SyncState {
                            last_synced_at,
                            last_error: Some(error),
                        },
                    );
                }
            }
        }
    }
}

const fn source_bit(source: Source) -> u8 {
    match source {
        Source::Jira => 1,
        Source::GitHub => 2,
        Source::Slack => 4,
    }
}

const fn context_source(context: &Context) -> Option<Source> {
    match context {
        Context::Ticket(_) => Some(Source::Jira),
        Context::PullRequest(_) => Some(Source::GitHub),
        Context::Slack(_) => Some(Source::Slack),
        Context::Note(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bench,
        domain::{Checks, PrState},
        engine::wait_signals,
    };
    use claims::assert_ok;
    use std::{hint::black_box, time::Instant};

    #[test]
    #[ignore = "manual performance benchmark"]
    fn benchmark_rebuild_500_contexts() {
        const WARMUP: u32 = 10;
        const ITERATIONS: u32 = 200;

        let base_ts: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
        let mut contexts = Vec::with_capacity(500);
        contexts.extend((1_u32..=150).map(|i| Context::Ticket(bench::ticket(i, base_ts))));
        contexts.extend(
            (1_u64..=150)
                .map(|i| Context::PullRequest(bench::pull_request(bench::REPO, i, 2, base_ts))),
        );
        contexts.extend((1_u32..=200).map(|i| {
            bench::slack(i, base_ts, |msg| {
                format!("Checking on rollout status for OPS-{i} message {msg}, logs look steady.")
            })
        }));
        assert_eq!(contexts.len(), 500);

        let mut inputs = CachedInputs {
            contexts,
            marks: HashMap::new(),
            waits: HashMap::new(),
            lapsed_waits: Vec::new(),
            context_marks: HashMap::new(),
            shared_for_review: HashSet::new(),
            auto_transitions: HashMap::new(),
            placements: HashMap::new(),
            reads: ReadState::default(),
            sync_states: HashMap::new(),
            dirty_threads: false,
        };
        let config = RebuildConfig {
            jira_projects: vec!["OPS".to_owned()],
            workflow: WorkflowConfig::default(),
            auto_settle_on_merge: true,
        };

        for _ in 0..WARMUP {
            let threads = inputs.build_threads(&config, base_ts);
            assert_eq!(threads.len(), 200);
        }

        let (watch_tx, _watch_rx) = watch::channel(inputs.initial_snapshot(&config, base_ts));
        let cap = usize::try_from(ITERATIONS).expect("fits usize");
        let mut rebuild_only = Vec::with_capacity(cap);
        let mut rebuild_and_publish = Vec::with_capacity(cap);

        for idx in 1..=ITERATIONS {
            let now = assert_ok!(Timestamp::from_second(
                base_ts.as_second().saturating_add(i64::from(idx))
            ));
            let start = Instant::now();
            let threads = inputs.build_threads(&config, now);
            rebuild_only.push(start.elapsed());
            assert_eq!(threads.len(), 200);

            inputs.sync_states.insert(
                Source::Jira,
                SyncState {
                    last_synced_at: Some(now),
                    last_error: None,
                },
            );
            let start = Instant::now();
            let snapshot = inputs.rebuild_and_publish(&config, now, &watch_tx);
            rebuild_and_publish.push(start.elapsed());
            assert_eq!(snapshot.revision, u64::from(idx));
            assert_eq!(snapshot.threads.len(), 200);
        }

        let read_start = Instant::now();
        for _ in 0_u32..10_000 {
            let snap = Arc::clone(&watch_tx.borrow());
            black_box(snap.revision);
        }
        let read_ns = read_start.elapsed().as_secs_f64() * 1e9 / 10_000.0;

        println!("BENCHMARK_SYNC_REBUILD_500_CONTEXTS contexts=500 threads=200");
        bench::print_stats("rebuild_only_ms", rebuild_only);
        bench::print_stats("rebuild_and_publish_ms", rebuild_and_publish);
        println!("snapshot_arc_read_ns: mean={read_ns:.1}");
    }

    #[test]
    fn a_lapsed_wait_stays_lapsed_when_the_item_changes_back_before_pruning() {
        let now: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
        let draft = |checks| {
            let mut context = Context::PullRequest(bench::pull_request("acme/api", 2, 2, now));
            if let Context::PullRequest(pr) = &mut context {
                pr.state = PrState::Draft;
                pr.unanswered.clear();
                pr.checks = checks;
            }
            context
        };
        let mut inputs = CachedInputs {
            contexts: vec![draft(Checks::Passing)],
            marks: HashMap::new(),
            waits: HashMap::new(),
            lapsed_waits: Vec::new(),
            context_marks: HashMap::new(),
            shared_for_review: HashSet::new(),
            auto_transitions: HashMap::new(),
            placements: HashMap::new(),
            reads: ReadState::default(),
            sync_states: HashMap::new(),
            dirty_threads: false,
        };
        let config = RebuildConfig {
            jira_projects: vec!["OPS".to_owned()],
            workflow: WorkflowConfig::default(),
            auto_settle_on_merge: true,
        };
        let (watch_tx, _rx) = watch::channel(inputs.initial_snapshot(&config, now));
        let thread = Arc::clone(&watch_tx.borrow().threads[0]);
        let wait = Wait {
            at: now,
            remind_at: None,
            baseline: wait_signals(&thread.contexts, &thread.actions),
        };
        inputs.set_wait(thread.id.clone(), wait);
        let waiting = inputs.rebuild_and_publish(&config, now, &watch_tx);
        assert_eq!(waiting.threads[0].state, ThreadState::Waiting);

        let mut fetched = |checks| {
            inputs.apply_refresh_updates(vec![AppliedSourceUpdate::Succeeded {
                source: Source::GitHub,
                contexts: Some(vec![draft(checks)]),
                shared_prs: Vec::new(),
                synced_at: now,
            }]);
            let snapshot = inputs.rebuild_and_publish(&config, now, &watch_tx);
            snapshot.threads[0].waiting
        };
        assert_eq!(fetched(Checks::Failing), None);
        assert_eq!(
            fetched(Checks::Passing),
            None,
            "the wait does not come back"
        );
        assert_eq!(inputs.take_lapsed_waits(), vec![(thread.id.clone(), now)]);
    }

    #[test]
    fn rebuild_reuses_arc_pointers_for_unchanged_threads() {
        let now: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
        let mut inputs = CachedInputs {
            contexts: vec![
                Context::Ticket(bench::ticket(1, now)),
                Context::Ticket(bench::ticket(2, now)),
            ],
            marks: HashMap::new(),
            waits: HashMap::new(),
            lapsed_waits: Vec::new(),
            context_marks: HashMap::new(),
            shared_for_review: HashSet::new(),
            auto_transitions: HashMap::new(),
            placements: HashMap::new(),
            reads: ReadState::default(),
            sync_states: HashMap::new(),
            dirty_threads: false,
        };
        let config = RebuildConfig {
            jira_projects: vec!["OPS".to_owned()],
            workflow: WorkflowConfig::default(),
            auto_settle_on_merge: true,
        };
        let initial = inputs.initial_snapshot(&config, now);
        let (watch_tx, _rx) = watch::channel(Arc::clone(&initial));

        // Updating only sync_states reuses the entire Arc<[Arc<Thread>]> slice.
        inputs.sync_states.insert(
            Source::Jira,
            SyncState {
                last_synced_at: Some(now),
                last_error: None,
            },
        );
        let after_sync_state = inputs.rebuild_and_publish(&config, now, &watch_tx);
        assert_eq!(after_sync_state.revision, 1);
        assert!(Arc::ptr_eq(&initial.threads, &after_sync_state.threads));

        // Snoozing thread 1 replaces thread 1's Arc while keeping thread 2's Arc identical.
        let id_1 = ThreadId::for_ticket(&TicketKey::parse("OPS-1").expect("valid key"));
        let id_2 = ThreadId::for_ticket(&TicketKey::parse("OPS-2").expect("valid key"));
        let until: Timestamp = assert_ok!("2026-12-12T09:00:00Z".parse());
        inputs.set_mark(id_1.clone(), Mark::Snoozed { until });
        let after_mark = inputs.rebuild_and_publish(&config, now, &watch_tx);
        assert_eq!(after_mark.revision, 2);

        let before_1 = initial.threads.iter().find(|t| t.id == id_1).expect("t1");
        let before_2 = initial.threads.iter().find(|t| t.id == id_2).expect("t2");
        let after_1 = after_mark
            .threads
            .iter()
            .find(|t| t.id == id_1)
            .expect("t1");
        let after_2 = after_mark
            .threads
            .iter()
            .find(|t| t.id == id_2)
            .expect("t2");
        assert!(!Arc::ptr_eq(before_1, after_1));
        assert!(Arc::ptr_eq(before_2, after_2));
    }
}
