use crate::{
    domain::ContextMark,
    store::{Source, SourceSyncWrite, StoreError},
    sync::{
        RefreshReport, SourceOutcome, SyncServiceInner,
        error::{Result, SourceError, SyncError},
        source::{ErasedContextSource, SourceFetch},
        state::AppliedSourceUpdate,
    },
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, PoisonError},
    time::Duration,
};
use tokio::{sync::watch, task::JoinSet};

pub(super) type RefreshResult = std::result::Result<RefreshReport, Arc<StoreError>>;

pub(super) enum RefreshSlot {
    Idle,
    Running(watch::Receiver<Option<RefreshResult>>),
}

struct SlotResetGuard {
    inner: Arc<SyncServiceInner>,
}

impl Drop for SlotResetGuard {
    fn drop(&mut self) {
        let mut slot = self
            .inner
            .refresh_slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *slot = RefreshSlot::Idle;
    }
}

impl SyncServiceInner {
    /// Coalesced full refresh across all configured sources
    ///
    /// If a full refresh is already in flight, this caller waits for that run
    /// and receives its [`RefreshReport`] without launching a second fetch.
    pub(super) async fn refresh_all_coalesced(self: &Arc<Self>) -> Result<RefreshReport> {
        let rx = {
            let mut slot = self
                .refresh_slot
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match &*slot {
                RefreshSlot::Running(existing) => existing.clone(),
                RefreshSlot::Idle => {
                    let (tx, rx) = watch::channel(None);
                    *slot = RefreshSlot::Running(rx.clone());
                    drop(slot);

                    let inner = Arc::clone(self);
                    tokio::spawn(async move {
                        let reset_guard = SlotResetGuard {
                            inner: Arc::clone(&inner),
                        };
                        let all_sources: Vec<Source> = inner.sources.keys().copied().collect();
                        let result = inner.execute_refresh(&all_sources).await;
                        // Reset the slot before waking waiters so a subsequent
                        // refresh starts a fresh run instead of seeing this one.
                        drop(reset_guard);
                        let _ = tx.send(Some(result));
                    });
                    rx
                }
            }
        };

        wait_for_refresh(rx).await
    }

    /// Refresh a specific subset of sources without coalescing into an earlier run
    ///
    /// Acquires `refresh_lock` so two refreshes never overlap, guaranteeing
    /// that a post-action refresh observes state after the action finished.
    pub(super) async fn refresh_selected(&self, sources: &[Source]) -> Result<RefreshReport> {
        self.execute_refresh(sources)
            .await
            .map_err(SyncError::Store)
    }

    async fn execute_refresh(&self, target_sources: &[Source]) -> RefreshResult {
        let _refresh_guard = self.refresh_lock.lock().await;

        let adapters: Vec<_> = target_sources
            .iter()
            .filter_map(|source| self.sources.get(source).map(Arc::clone))
            .collect();

        if adapters.is_empty() {
            return Ok(RefreshReport {
                outcomes: BTreeMap::new(),
                snapshot: self.current_snapshot(),
            });
        }

        let fetched = fetch_sources_concurrently(adapters, self.source_timeout).await;
        let RefreshPlan {
            outcomes,
            updates,
            carried_marks,
        } = self.plan_refresh_updates(fetched);

        let shared_pairs_per_update: Vec<Vec<(&str, u64)>> = updates
            .iter()
            .map(|update| match update {
                AppliedSourceUpdate::Succeeded { shared_prs, .. } => shared_prs
                    .iter()
                    .map(|pr| (pr.repo.as_str(), pr.number))
                    .collect(),
                AppliedSourceUpdate::Failed { .. } => Vec::new(),
            })
            .collect();
        let writes: Vec<SourceSyncWrite<'_>> = updates
            .iter()
            .zip(&shared_pairs_per_update)
            .map(|(update, shared_pairs)| match update {
                AppliedSourceUpdate::Succeeded {
                    source,
                    contexts,
                    synced_at,
                    ..
                } => SourceSyncWrite::Succeeded {
                    source: *source,
                    contexts: contexts.as_deref(),
                    shared_prs: shared_pairs,
                    synced_at: *synced_at,
                },
                AppliedSourceUpdate::Failed { source, error } => SourceSyncWrite::Failed {
                    source: *source,
                    error: error.as_str(),
                },
            })
            .collect();

        // Saved first: once the batch replaces merged DM rows, nothing is left
        // to carry their answers over from
        for (key, mark) in &carried_marks {
            self.store
                .set_context_mark(key, *mark)
                .await
                .map_err(Arc::new)?;
        }
        self.store
            .save_refresh_batch(&writes)
            .await
            .map_err(Arc::new)?;

        let snapshot = self.mutate_and_rebuild(|inputs| {
            for (key, mark) in carried_marks {
                inputs.set_context_mark(key, mark);
            }
            inputs.apply_refresh_updates(updates);
        });

        Ok(RefreshReport { outcomes, snapshot })
    }

    /// Compare incoming batches against the in-memory cache so unchanged
    /// sources skip JSON serialization and `DELETE`+`INSERT` in `SQLite`,
    /// and find the statuses that merged DM rows about to be replaced carry
    /// over.
    fn plan_refresh_updates(
        &self,
        fetched: Vec<(Source, std::result::Result<SourceFetch, SourceError>)>,
    ) -> RefreshPlan {
        let mut outcomes = BTreeMap::new();
        let mut updates = Vec::with_capacity(fetched.len());
        let mut carried_marks = Vec::new();
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        for (source, result) in fetched {
            match result {
                Ok(fetch) => {
                    let synced_at = (self.clock)();
                    let context_count = fetch.contexts.len();
                    let shared_pr_count = fetch.shared_prs.len();
                    let changed_contexts =
                        (!state.contexts_match(source, &fetch.contexts)).then_some(fetch.contexts);
                    if source == Source::Slack
                        && let Some(contexts) = &changed_contexts
                    {
                        carried_marks.extend(state.merged_dm_marks(contexts));
                    }
                    let new_shared_prs = fetch
                        .shared_prs
                        .into_iter()
                        .filter(|pr| !state.is_pr_shared(&pr.repo, pr.number))
                        .collect();

                    outcomes.insert(
                        source,
                        SourceOutcome::Succeeded {
                            context_count,
                            shared_pr_count,
                        },
                    );
                    updates.push(AppliedSourceUpdate::Succeeded {
                        source,
                        contexts: changed_contexts,
                        shared_prs: new_shared_prs,
                        synced_at,
                    });
                }
                Err(error) => {
                    let message = error.message().to_owned();
                    outcomes.insert(
                        source,
                        SourceOutcome::Failed {
                            error: message.clone(),
                            retry_after: error.retry_after(),
                        },
                    );
                    updates.push(AppliedSourceUpdate::Failed {
                        source,
                        error: message,
                    });
                }
            }
        }
        drop(state);
        RefreshPlan {
            outcomes,
            updates,
            carried_marks,
        }
    }
}

/// What a refresh writes and applies
struct RefreshPlan {
    outcomes: BTreeMap<Source, SourceOutcome>,
    updates: Vec<AppliedSourceUpdate>,
    /// Statuses carried over from merged DM rows the refresh replaces
    carried_marks: Vec<(String, ContextMark)>,
}

async fn fetch_sources_concurrently(
    adapters: Vec<Arc<dyn ErasedContextSource>>,
    timeout: Duration,
) -> Vec<(Source, std::result::Result<SourceFetch, SourceError>)> {
    let mut join_set = JoinSet::new();
    let mut task_sources = HashMap::with_capacity(adapters.len());

    for adapter in adapters {
        let source = adapter.source();
        let handle = join_set.spawn(async move {
            let outcome = tokio::time::timeout(timeout, adapter.fetch())
                .await
                .unwrap_or_else(|_| Err(SourceError::timeout(source, timeout)));
            (source, outcome)
        });
        task_sources.insert(handle.id(), source);
    }

    let mut fetched = Vec::with_capacity(task_sources.len());
    // Drain all source fetches before persisting to SQLite so no per-source
    // timeout timers remain active across blocking database worker hops.
    while let Some(joined) = join_set.join_next().await {
        let entry = match joined {
            Ok((source, result)) => (source, result),
            Err(join_error) => {
                let Some(source) = task_sources.remove(&join_error.id()) else {
                    continue;
                };
                (
                    source,
                    Err(SourceError::new(format!(
                        "{source} refresh task failed: {join_error}"
                    ))),
                )
            }
        };
        fetched.push(entry);
    }
    fetched
}

async fn wait_for_refresh(mut rx: watch::Receiver<Option<RefreshResult>>) -> Result<RefreshReport> {
    loop {
        let value = rx.borrow_and_update().clone();
        if let Some(result) = value {
            return result.map_err(SyncError::Store);
        }
        rx.changed().await.map_err(|_| SyncError::RefreshAborted)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{
            Checks, Context, Person, PrRole, PrState, PullRequest, ReviewDecision, Staging,
            StatusCategory, ThreadId, Ticket, TicketKey,
        },
        store::Store,
        sync::{ContextSource, PullRequestRef, SourceFetch, SyncService},
    };
    use claims::{assert_ok, assert_some, assert_some_eq};
    use jiff::Timestamp;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::{Barrier, Notify};

    fn ts(raw: &str) -> Timestamp {
        assert_ok!(raw.parse())
    }

    fn ticket(key: &str, summary: &str, at: Timestamp) -> Context {
        Context::Ticket(Ticket {
            key: TicketKey::parse(key).expect("valid key"),
            summary: summary.to_owned(),
            status: "In Progress".to_owned(),
            category: StatusCategory::InProgress,
            url: format!("https://jira.example.test/browse/{key}"),
            updated_at: at,
            discussion: crate::domain::Discussion::default(),
            relations: crate::domain::Relations::default(),
        })
    }

    fn pr(repo: &str, number: u64, title: &str, at: Timestamp) -> Context {
        let author = Person {
            id: "me".to_owned(),
            name: "Me".to_owned(),
        };
        Context::PullRequest(PullRequest {
            repo: repo.to_owned(),
            number,
            title: title.to_owned(),
            url: format!("https://github.example.test/{repo}/pull/{number}"),
            description: String::new(),
            author,
            role: PrRole::Author,
            state: PrState::Open,
            checks: Checks::Passing,
            review: ReviewDecision::Pending,
            unanswered: Vec::new(),
            ticket: None,
            updated_at: at,
            merged_at: None,
            staging: Staging::Untracked,
        })
    }

    enum FakeBehavior {
        Ok(SourceFetch),
        Fail(&'static str, Option<Duration>),
        Hang,
        Barrier(Arc<Barrier>, Vec<Context>),
        Gated(Arc<AtomicUsize>, Arc<Notify>, Arc<Notify>, Vec<Context>),
    }

    struct FakeSource(Source, FakeBehavior);

    impl ContextSource for FakeSource {
        fn source(&self) -> Source {
            self.0
        }

        async fn fetch(&self) -> std::result::Result<SourceFetch, SourceError> {
            match &self.1 {
                FakeBehavior::Ok(fetch) => Ok(fetch.clone()),
                FakeBehavior::Fail(msg, hint) => Err(SourceError::rate_limited(*msg, *hint)),
                FakeBehavior::Hang => std::future::pending().await,
                FakeBehavior::Barrier(barrier, contexts) => {
                    barrier.wait().await;
                    Ok(SourceFetch::contexts(contexts.clone()))
                }
                FakeBehavior::Gated(calls, entered, release, contexts) => {
                    calls.fetch_add(1, Ordering::SeqCst);
                    entered.notify_one();
                    release.notified().await;
                    Ok(SourceFetch::contexts(contexts.clone()))
                }
            }
        }
    }

    async fn temp_store() -> (tempfile::TempDir, Store) {
        let dir = assert_ok!(tempfile::tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        (dir, store)
    }

    #[tokio::test]
    async fn fetches_sources_concurrently_and_notifies_once() {
        let (_dir, store) = temp_store().await;
        let at = ts("2026-12-11T10:00:00Z");
        // Both sources must reach the barrier simultaneously or this times out.
        let barrier = Arc::new(Barrier::new(2));

        let service = assert_ok!(
            SyncService::builder(store)
                .source_timeout(Duration::from_secs(2))
                .with_clock(move || at)
                .with_source(FakeSource(
                    Source::Jira,
                    FakeBehavior::Barrier(Arc::clone(&barrier), vec![ticket("OPS-1", "T1", at)]),
                ))
                .with_source(FakeSource(
                    Source::GitHub,
                    FakeBehavior::Barrier(barrier, vec![pr("acme/api", 7, "PR 7", at)]),
                ))
                .build()
                .await
        );

        let mut sub = service.subscribe();
        assert_eq!(sub.current().revision, 0);
        let report = assert_ok!(service.refresh().await);
        assert!(report.all_succeeded());
        assert_eq!(report.snapshot.threads.len(), 2);
        assert_eq!(assert_some!(sub.next_change().await).revision, 1);
        assert!(!sub.has_changed());
    }

    #[tokio::test]
    async fn one_source_failing_preserves_its_old_snapshot_while_others_update() {
        let (_dir, store) = temp_store().await;
        let (initial_at, refresh_at) = (ts("2026-12-11T09:00:00Z"), ts("2026-12-11T10:00:00Z"));
        let cached_pr = pr("acme/api", 10, "Cached PR", initial_at);
        assert_ok!(
            store
                .save_sync_snapshot(Source::GitHub, &[cached_pr], initial_at)
                .await
        );

        let fresh = SourceFetch::contexts(vec![ticket("OPS-9", "Fresh Jira", refresh_at)]);
        let shared =
            SourceFetch::with_shared_prs(Vec::new(), vec![PullRequestRef::new("acme/api", 10)]);
        let service = assert_ok!(
            SyncService::builder(store.clone())
                .with_clock(move || refresh_at)
                .with_source(FakeSource(Source::Jira, FakeBehavior::Ok(fresh)))
                .with_source(FakeSource(
                    Source::GitHub,
                    FakeBehavior::Fail("GitHub rate limit exceeded", Some(Duration::from_secs(90))),
                ))
                .with_source(FakeSource(Source::Slack, FakeBehavior::Ok(shared)))
                .build()
                .await
        );

        let report = assert_ok!(service.refresh().await);
        assert!(report.has_errors());
        assert_some_eq!(report.max_retry_after(), Duration::from_secs(90));
        let ids: Vec<&str> = report
            .snapshot
            .threads
            .iter()
            .map(|t| t.id.as_str())
            .collect();
        assert!(ids.contains(&"ticket:OPS-9") && ids.contains(&"pr:acme/api#10"));

        let pr_thread = report
            .snapshot
            .threads
            .iter()
            .find(|t| t.id == ThreadId::for_pull_request("acme/api", 10))
            .expect("cached PR survived GitHub failure");
        assert_eq!(pr_thread.actions, Vec::new());

        let gh = report
            .snapshot
            .sync_states
            .get(&Source::GitHub)
            .expect("github sync state");
        assert_some_eq!(gh.last_synced_at, initial_at);
        assert_some_eq!(gh.last_error.as_deref(), "GitHub rate limit exceeded");
        assert_eq!(
            assert_ok!(store.load_contexts_for_source(Source::GitHub).await).len(),
            1
        );
    }

    #[tokio::test]
    async fn per_source_timeout_fails_hanging_source_without_blocking_others() {
        let (_dir, store) = temp_store().await;
        let at = ts("2026-12-11T10:00:00Z");

        let fast = SourceFetch::contexts(vec![ticket("OPS-3", "Fast Jira", at)]);
        let service = assert_ok!(
            SyncService::builder(store)
                .source_timeout(Duration::from_millis(50))
                .with_clock(move || at)
                .with_source(FakeSource(Source::Jira, FakeBehavior::Ok(fast)))
                .with_source(FakeSource(Source::GitHub, FakeBehavior::Hang))
                .build()
                .await
        );

        let report = assert_ok!(service.refresh().await);
        assert!(matches!(
            report.outcomes.get(&Source::Jira),
            Some(SourceOutcome::Succeeded {
                context_count: 1,
                ..
            })
        ));
        assert!(matches!(
            report.outcomes.get(&Source::GitHub),
            Some(SourceOutcome::Failed { error, .. }) if error.contains("timed out")
        ));
        assert_eq!(report.snapshot.threads.len(), 1);
    }

    #[tokio::test]
    async fn concurrent_refresh_calls_coalesce_into_one_fetch() {
        let (_dir, store) = temp_store().await;
        let at = ts("2026-12-11T10:00:00Z");
        let calls = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());

        let service = assert_ok!(
            SyncService::builder(store)
                .with_clock(move || at)
                .with_source(FakeSource(
                    Source::Jira,
                    FakeBehavior::Gated(
                        Arc::clone(&calls),
                        Arc::clone(&entered),
                        Arc::clone(&release),
                        vec![ticket("OPS-5", "Coalesced", at)],
                    ),
                ))
                .build()
                .await
        );

        let spawn_refresh = || {
            let service = service.clone();
            tokio::spawn(async move { service.refresh().await })
        };

        let (first, entered_wait) = (spawn_refresh(), entered.notified());
        entered_wait.await;
        let (second, third) = (spawn_refresh(), spawn_refresh());
        tokio::task::yield_now().await;
        release.notify_one();

        let (r1, r2, r3) = (
            assert_ok!(assert_ok!(first.await)),
            assert_ok!(assert_ok!(second.await)),
            assert_ok!(assert_ok!(third.await)),
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(r1.snapshot.revision, r2.snapshot.revision);
        assert_eq!(r2.snapshot.revision, r3.snapshot.revision);

        let fourth = spawn_refresh();
        entered.notified().await;
        release.notify_one();
        assert_ok!(assert_ok!(fourth.await));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    struct FlippingSource {
        source: Source,
        changed: Arc<std::sync::atomic::AtomicBool>,
        a: SourceFetch,
        b: SourceFetch,
        toggle: std::sync::atomic::AtomicBool,
    }

    impl ContextSource for FlippingSource {
        fn source(&self) -> Source {
            self.source
        }

        fn fetch(
            &self,
        ) -> impl std::future::Future<Output = std::result::Result<SourceFetch, SourceError>>
        {
            let fetch = if self.changed.load(Ordering::SeqCst) {
                if self.toggle.fetch_xor(true, Ordering::SeqCst) {
                    self.a.clone()
                } else {
                    self.b.clone()
                }
            } else {
                self.a.clone()
            };
            std::future::ready(Ok(fetch))
        }
    }

    fn bench_jira(summary_suffix: &str, base_ts: Timestamp) -> Vec<Context> {
        (1_u32..=150)
            .map(|idx| {
                ticket(
                    &format!("OPS-{idx}"),
                    &format!("Harden background sync retry queue {summary_suffix} #{idx}"),
                    base_ts,
                )
            })
            .collect()
    }

    fn bench_github(title_suffix: &str, base_ts: Timestamp) -> Vec<Context> {
        use crate::domain::Message;
        (1_u64..=150)
            .map(|idx| {
                let Context::PullRequest(mut p) = pr(
                    "acme/backend-service",
                    idx,
                    &format!("OPS-{idx}: Tighten idempotency {title_suffix}"),
                    base_ts,
                ) else {
                    panic!("expected pull request");
                };
                p.ticket = TicketKey::parse(&format!("OPS-{idx}"));
                p.unanswered = vec![Message {
                    author: Person {
                        id: "rev-1".to_owned(),
                        name: "Reviewer 1".to_owned(),
                    },
                    from_me: false,
                    text: "Should we cap retries on 429?".to_owned(),
                    at: base_ts,
                    url: None,
                    mentions_me: false,
                }];
                Context::PullRequest(p)
            })
            .collect()
    }

    fn bench_slack(base_ts: Timestamp) -> SourceFetch {
        use crate::domain::{ChannelKind, Message, SlackThread};
        let contexts = (1_u32..=200)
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
                            text: format!("Rollout status OPS-{idx} msg {msg}"),
                            at: base_ts,
                            url: None,
                            mentions_me: false,
                        })
                        .collect(),
                    ticket: TicketKey::parse(&format!("OPS-{idx}")),
                })
            })
            .collect();
        let shared_prs = (1_u64..=30)
            .map(|idx| PullRequestRef::new("acme/backend-service", idx))
            .collect();
        SourceFetch::with_shared_prs(contexts, shared_prs)
    }

    fn print_refresh_stats(label: &str, mut samples: Vec<Duration>) {
        samples.sort_unstable();
        let count = u32::try_from(samples.len()).expect("fits u32");
        let total_ms: f64 = samples.iter().map(|d| d.as_secs_f64() * 1000.0).sum();
        let min_ms = samples[0].as_secs_f64() * 1000.0;
        let p50_ms = samples[samples.len() / 2].as_secs_f64() * 1000.0;
        let p95_ms = samples[samples.len().saturating_mul(95) / 100].as_secs_f64() * 1000.0;
        let mean_ms = total_ms / f64::from(count);
        println!("{label}: min={min_ms:.3} p50={p50_ms:.3} p95={p95_ms:.3} mean={mean_ms:.3}");
    }

    #[tokio::test]
    #[ignore = "manual performance benchmark"]
    async fn benchmark_refresh_3_sources_500_contexts() {
        use std::{sync::atomic::AtomicI64, time::Instant};

        const WARMUP: usize = 5;
        const ITERATIONS: usize = 40;

        let (_dir, store) = temp_store().await;
        let base_ts = ts("2026-12-11T10:00:00Z");

        let changed = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let tick = Arc::new(AtomicI64::new(base_ts.as_second()));
        let service = assert_ok!(
            SyncService::builder(store)
                .jira_projects(["OPS"])
                .with_clock({
                    let tick = Arc::clone(&tick);
                    move || {
                        let sec = tick.fetch_add(1, Ordering::SeqCst);
                        assert_ok!(Timestamp::from_second(sec))
                    }
                })
                .with_source(FlippingSource {
                    source: Source::Jira,
                    changed: Arc::clone(&changed),
                    a: SourceFetch::contexts(bench_jira("v1", base_ts)),
                    b: SourceFetch::contexts(bench_jira("v2", base_ts)),
                    toggle: std::sync::atomic::AtomicBool::new(false),
                })
                .with_source(FlippingSource {
                    source: Source::GitHub,
                    changed: Arc::clone(&changed),
                    a: SourceFetch::contexts(bench_github("v1", base_ts)),
                    b: SourceFetch::contexts(bench_github("v2", base_ts)),
                    toggle: std::sync::atomic::AtomicBool::new(false),
                })
                .with_source(FlippingSource {
                    source: Source::Slack,
                    changed: Arc::clone(&changed),
                    a: bench_slack(base_ts),
                    b: bench_slack(base_ts),
                    toggle: std::sync::atomic::AtomicBool::new(false),
                })
                .build()
                .await
        );

        for _ in 0..WARMUP {
            assert_ok!(service.refresh().await);
        }

        let mut changed_samples = Vec::with_capacity(ITERATIONS);
        for _ in 0..ITERATIONS {
            let start = Instant::now();
            let report = assert_ok!(service.refresh().await);
            changed_samples.push(start.elapsed());
            assert!(report.all_succeeded());
            assert_eq!(report.snapshot.threads.len(), 200);
        }

        changed.store(false, Ordering::SeqCst);
        // Prime steady-state once so the next iterations are truly unchanged.
        assert_ok!(service.refresh().await);

        let mut unchanged_samples = Vec::with_capacity(ITERATIONS);
        for _ in 0..ITERATIONS {
            let start = Instant::now();
            let report = assert_ok!(service.refresh().await);
            unchanged_samples.push(start.elapsed());
            assert!(report.all_succeeded());
            assert_eq!(report.snapshot.threads.len(), 200);
        }

        println!("BENCHMARK_REFRESH_3_SOURCES_500_CONTEXTS contexts=500 shared_prs=30");
        print_refresh_stats("refresh_changed_ms", changed_samples);
        print_refresh_stats("refresh_unchanged_ms", unchanged_samples);
    }
}
