use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::domain::{Context, Mark, Note, NoteId, PullRequest, Thread, ThreadId};
use crate::engine::{Input, WorkflowConfig, build_threads};
use crate::store::{Source, Store, SyncState};
use crate::sync::error::Result;
use crate::sync::source::PullRequestRef;

/// Immutable snapshot of derived threads and per-source sync status
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxSnapshot {
    /// Monotonically increasing revision number, starting at 0 at startup
    pub revision: u64,
    /// Derived threads sorted newest-first
    pub threads: Vec<Thread>,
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
}

#[derive(Debug)]
pub(super) enum AppliedSourceUpdate {
    Succeeded {
        source: Source,
        contexts: Vec<Context>,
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
    shared_for_review: HashSet<ThreadId>,
    sync_states: HashMap<Source, SyncState>,
}

impl CachedInputs {
    /// Load all startup inputs from SQLite concurrently without any network call
    pub(super) async fn load_from_store(store: &Store) -> Result<Self> {
        let (cached_contexts, notes, marks, shared_prs, sync_states) = tokio::try_join!(
            store.load_contexts(),
            store.list_notes(),
            store.load_marks(),
            store.load_shared_prs(),
            store.load_sync_states(),
        )?;

        let mut contexts = Vec::with_capacity(cached_contexts.len().saturating_add(notes.len()));
        contexts.extend(cached_contexts);
        contexts.extend(notes.into_iter().map(Context::Note));

        let shared_for_review = shared_prs
            .into_keys()
            .map(|(repo, number)| ThreadId::for_pull_request(&repo, number))
            .collect();

        Ok(Self {
            contexts,
            marks,
            shared_for_review,
            sync_states,
        })
    }

    /// Derive the current sorted thread list from in-memory inputs
    pub(super) fn build_threads(&self, config: &RebuildConfig, now: Timestamp) -> Vec<Thread> {
        let jira_projects: Vec<&str> = config.jira_projects.iter().map(String::as_str).collect();
        build_threads(
            &Input {
                contexts: &self.contexts,
                marks: &self.marks,
                shared_for_review: &self.shared_for_review,
                jira_projects: &jira_projects,
                workflow: &config.workflow,
            },
            now,
        )
    }

    /// Build the initial revision-0 snapshot
    pub(super) fn initial_snapshot(
        &self,
        config: &RebuildConfig,
        now: Timestamp,
    ) -> Arc<InboxSnapshot> {
        Arc::new(InboxSnapshot {
            revision: 0,
            threads: self.build_threads(config, now),
            sync_states: self.sync_states.clone(),
        })
    }

    /// Rebuild and publish a new snapshot only if observable state changed
    pub(super) fn rebuild_and_publish(
        &self,
        config: &RebuildConfig,
        now: Timestamp,
        watch_tx: &watch::Sender<Arc<InboxSnapshot>>,
    ) -> Arc<InboxSnapshot> {
        let threads = self.build_threads(config, now);
        let previous = Arc::clone(&watch_tx.borrow());
        if previous.sync_states == self.sync_states && previous.threads == threads {
            return previous;
        }
        let next = Arc::new(InboxSnapshot {
            revision: previous.revision.saturating_add(1),
            threads,
            sync_states: self.sync_states.clone(),
        });
        watch_tx.send_replace(Arc::clone(&next));
        next
    }

    /// Apply a batch of per-source refresh outcomes in one pass without cloning unchanged sources
    pub(super) fn apply_refresh_updates(&mut self, updates: Vec<AppliedSourceUpdate>) {
        let mut replaced_sources = HashSet::new();
        let mut incoming_count: usize = 0;

        for update in &updates {
            if let AppliedSourceUpdate::Succeeded {
                source, contexts, ..
            } = update
            {
                replaced_sources.insert(*source);
                incoming_count = incoming_count.saturating_add(contexts.len());
            }
        }

        if !replaced_sources.is_empty() {
            self.contexts.retain(|context| {
                context_source(context).is_none_or(|source| !replaced_sources.contains(&source))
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
                    self.contexts.extend(contexts);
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

    pub(super) fn set_mark(&mut self, thread_id: ThreadId, mark: Mark) {
        self.marks.insert(thread_id, mark);
    }

    pub(super) fn remove_mark(&mut self, thread_id: &ThreadId) -> bool {
        self.marks.remove(thread_id).is_some()
    }

    pub(super) fn add_note(&mut self, note: Note) {
        self.contexts.push(Context::Note(note));
    }

    pub(super) fn edit_note(&mut self, updated: &Note) -> bool {
        for context in &mut self.contexts {
            if let Context::Note(existing) = context
                && existing.id == updated.id
            {
                existing.text.clone_from(&updated.text);
                return true;
            }
        }
        false
    }

    pub(super) fn delete_note(&mut self, id: &NoteId) -> bool {
        let before = self.contexts.len();
        self.contexts
            .retain(|context| !matches!(context, Context::Note(note) if note.id == *id));
        self.contexts.len() < before
    }

    pub(super) fn mark_pr_shared(&mut self, repo: &str, number: u64) {
        self.shared_for_review
            .insert(ThreadId::for_pull_request(repo, number));
    }

    pub(super) fn find_pull_request(&self, repo: &str, number: u64) -> Option<&PullRequest> {
        self.contexts.iter().find_map(|context| match context {
            Context::PullRequest(pr) if pr.repo == repo && pr.number == number => Some(pr),
            _ => None,
        })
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
    use std::time::{Duration, Instant};

    use claims::assert_ok;

    use crate::domain::{
        ChannelKind, Checks, Message, Person, PrRole, PrState, ReviewDecision, SlackThread,
        StatusCategory, Ticket, TicketKey,
    };

    use super::*;

    fn bench_ticket(idx: u32, at: Timestamp) -> Context {
        Context::Ticket(Ticket {
            key: TicketKey::parse(&format!("OPS-{idx}")).expect("valid ticket key"),
            summary: format!("Harden background sync retry queue and metrics batch #{idx}"),
            status: "In Progress".to_owned(),
            category: StatusCategory::InProgress,
            url: format!("https://jira.example.test/browse/OPS-{idx}"),
            updated_at: at,
        })
    }

    fn bench_pr(repo: &str, idx: u64, at: Timestamp) -> Context {
        let unanswered = (1_u32..=2)
            .map(|comment| Message {
                author: Person {
                    id: format!("rev-{comment}"),
                    name: format!("Reviewer {comment}"),
                },
                from_me: false,
                text: format!(
                    "Should we cap retries when the upstream returns 429 on attempt {comment}?"
                ),
                at,
                url: Some(format!(
                    "https://github.example.test/{repo}/pull/{idx}#r{comment}"
                )),
            })
            .collect();
        Context::PullRequest(PullRequest {
            repo: repo.to_owned(),
            number: idx,
            title: format!("OPS-{idx}: Tighten idempotency checks for webhook ingest"),
            url: format!("https://github.example.test/{repo}/pull/{idx}"),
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
            unanswered,
            ticket: TicketKey::parse(&format!("OPS-{idx}")),
            updated_at: at,
        })
    }

    fn bench_slack(idx: u32, at: Timestamp) -> Context {
        let messages = (1_u32..=3)
            .map(|msg| Message {
                author: Person {
                    id: format!("U{msg:04}"),
                    name: format!("Teammate {msg}"),
                },
                from_me: msg == 2,
                text: format!(
                    "Checking on rollout status for OPS-{idx} message {msg}, logs look steady."
                ),
                at,
                url: None,
            })
            .collect();
        Context::Slack(SlackThread {
            channel_id: format!("C01OPS{idx:03}"),
            channel_name: "backend-ops".to_owned(),
            kind: ChannelKind::Channel,
            thread_ts: format!("171257{idx:04}.000100"),
            permalink: format!(
                "https://slack.example.test/archives/C01OPS{idx:03}/p171257{idx:04}000100"
            ),
            messages,
            ticket: TicketKey::parse(&format!("OPS-{idx}")),
        })
    }

    fn print_bench_stats(label: &str, mut samples: Vec<Duration>) {
        samples.sort_unstable();
        let count = u32::try_from(samples.len()).expect("sample count fits u32");
        let total_ms: f64 = samples.iter().map(|d| d.as_secs_f64() * 1000.0).sum();
        let min_ms = samples[0].as_secs_f64() * 1000.0;
        let p50_ms = samples[samples.len() / 2].as_secs_f64() * 1000.0;
        let p95_ms = samples[samples.len().saturating_mul(95) / 100].as_secs_f64() * 1000.0;
        let mean_ms = total_ms / f64::from(count);
        println!("{label}: min={min_ms:.3} p50={p50_ms:.3} p95={p95_ms:.3} mean={mean_ms:.3}");
    }

    #[test]
    #[ignore = "manual performance benchmark"]
    fn benchmark_rebuild_500_contexts() {
        const WARMUP: u32 = 10;
        const ITERATIONS: u32 = 200;

        let base_ts: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
        let mut contexts = Vec::with_capacity(500);
        contexts.extend((1_u32..=150).map(|i| bench_ticket(i, base_ts)));
        contexts.extend((1_u64..=150).map(|i| bench_pr("acme/backend-service", i, base_ts)));
        contexts.extend((1_u32..=200).map(|i| bench_slack(i, base_ts)));
        assert_eq!(contexts.len(), 500);

        let mut inputs = CachedInputs {
            contexts,
            marks: HashMap::new(),
            shared_for_review: HashSet::new(),
            sync_states: HashMap::new(),
        };
        let config = RebuildConfig {
            jira_projects: vec!["OPS".to_owned()],
            workflow: WorkflowConfig::default(),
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
            std::hint::black_box(snap.revision);
        }
        let read_ns = read_start.elapsed().as_secs_f64() * 1e9 / 10_000.0;

        println!("BENCHMARK_SYNC_REBUILD_500_CONTEXTS contexts=500 threads=200");
        print_bench_stats("rebuild_only_ms", rebuild_only);
        print_bench_stats("rebuild_and_publish_ms", rebuild_and_publish);
        println!("snapshot_arc_read_ns: mean={read_ns:.1}");
    }
}
