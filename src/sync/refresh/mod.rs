mod fetch;

use crate::{
    domain::ContextMark,
    store::{Source, SourceSyncWrite, StoreError},
    sync::{
        RefreshReport, SourceOutcome, SyncServiceInner,
        error::{Result, SourceError, SyncError},
        refresh::fetch::{fetch_sources_concurrently, log_failed_fetch, log_saved_refresh},
        source::SourceFetch,
        start::FetchedMoves,
        state::AppliedSourceUpdate,
    },
};
use dioxus::logger::tracing::{debug, error};
use jiff::Timestamp;
use std::{
    collections::BTreeMap,
    sync::{Arc, PoisonError},
    time::Instant,
};
use tokio::{spawn, sync::watch};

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
                RefreshSlot::Running(existing) => {
                    debug!("Waiting for the refresh already running");
                    existing.clone()
                }
                RefreshSlot::Idle => {
                    let (tx, rx) = watch::channel(None);
                    *slot = RefreshSlot::Running(rx.clone());
                    drop(slot);

                    let inner = Arc::clone(self);
                    spawn(async move {
                        let reset_guard = SlotResetGuard {
                            inner: Arc::clone(&inner),
                        };
                        let all_sources = inner.sources.keys().copied().collect::<Vec<_>>();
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

        let adapters = target_sources
            .iter()
            .filter_map(|source| self.sources.get(source).map(Arc::clone))
            .collect::<Vec<_>>();

        if adapters.is_empty() {
            return Ok(RefreshReport {
                outcomes: BTreeMap::new(),
                snapshot: self.current_snapshot(),
            });
        }

        let added = self
            .ticket_fetcher
            .as_ref()
            .filter(|_| target_sources.contains(&Source::Jira))
            .map(|fetcher| {
                let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                (Arc::clone(fetcher), state.added_ticket_keys())
            })
            .filter(|(_, keys)| !keys.is_empty());
        let started = Instant::now();
        let (fetched, elapsed) =
            fetch_sources_concurrently(adapters, added, self.source_timeout).await;
        let fetch_elapsed = started.elapsed();
        for (source, result) in &fetched {
            if let Err(error) = result {
                log_failed_fetch(*source, error, elapsed.get(source).copied());
            }
        }
        let RefreshPlan {
            outcomes,
            updates,
            carried_marks,
            moves,
        } = self.plan_refresh_updates(fetched);

        let shared_pairs_per_update = updates
            .iter()
            .map(|update| match update {
                AppliedSourceUpdate::Succeeded { shared_prs, .. } => shared_prs
                    .iter()
                    .map(|pr| (pr.repo.as_str(), pr.number))
                    .collect(),
                AppliedSourceUpdate::Failed { .. } => Vec::new(),
            })
            .collect::<Vec<_>>();
        let writes = updates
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
            .collect::<Vec<_>>();

        let save_started = Instant::now();
        if let Err(error) = self.save_refresh(&carried_marks, &writes).await {
            error!(
                sources = writes.len(),
                store_error = %error.category(),
                "Could not save a refresh; the inbox keeps what it showed"
            );
            return Err(Arc::new(error));
        }
        log_saved_refresh(
            &outcomes,
            &updates,
            &elapsed,
            fetch_elapsed,
            save_started.elapsed(),
        );

        let snapshot = self.mutate_and_rebuild(|inputs| {
            for (key, mark) in carried_marks {
                inputs.set_context_mark(key, mark);
            }
            inputs.apply_refresh_updates(updates);
        });
        if let Some((moves, at)) = moves {
            self.ticket_moves
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .observe(moves, at);
        }

        Ok(RefreshReport { outcomes, snapshot })
    }

    async fn save_refresh(
        &self,
        carried_marks: &[(String, ContextMark)],
        writes: &[SourceSyncWrite<'_>],
    ) -> std::result::Result<(), StoreError> {
        // Saved first: once the batch replaces merged DM rows, nothing is left
        // to carry their answers over from
        self.store.set_context_marks(carried_marks).await?;
        self.store.save_refresh_batch(writes).await
    }

    /// Compare incoming batches against the in-memory cache so unchanged
    /// sources skip JSON serialization and `DELETE`+`INSERT` in `SQLite`,
    /// find the statuses that merged DM rows about to be replaced carry
    /// over, and find the user's tickets that left to do or returned to it.
    fn plan_refresh_updates(
        &self,
        fetched: Vec<(Source, std::result::Result<SourceFetch, SourceError>)>,
    ) -> RefreshPlan {
        let mut outcomes = BTreeMap::new();
        let mut updates = Vec::with_capacity(fetched.len());
        let mut carried_marks = Vec::new();
        let mut moves = None;
        let mut key_buf = String::new();
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        for (source, result) in fetched {
            match result {
                Ok(fetch) => {
                    let synced_at = (self.clock)();
                    let context_count = fetch.contexts.len();
                    let shared_pr_count = fetch.shared_prs.len();
                    let changed = !state.contexts_match(source, &fetch.contexts);
                    if source == Source::Jira {
                        let (left, returned) = if changed {
                            state.ticket_to_do_moves(&fetch.contexts)
                        } else {
                            (Vec::new(), Vec::new())
                        };
                        let ended = self
                            .ticket_moves
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .ended_by_tocca(&fetch.contexts);
                        let fetched = FetchedMoves {
                            left,
                            returned,
                            ended,
                        };
                        moves = Some((fetched, synced_at));
                    }
                    let changed_contexts = changed.then_some(fetch.contexts);
                    if source == Source::Slack
                        && let Some(contexts) = &changed_contexts
                    {
                        carried_marks.extend(state.merged_dm_marks(contexts));
                    }
                    let new_shared_prs = fetch
                        .shared_prs
                        .into_iter()
                        .filter(|pr| !state.is_pr_shared(&pr.repo, pr.number, &mut key_buf))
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
            moves,
        }
    }
}

/// What a refresh writes and applies
struct RefreshPlan {
    outcomes: BTreeMap<Source, SourceOutcome>,
    updates: Vec<AppliedSourceUpdate>,
    /// Statuses carried over from merged DM rows the refresh replaces
    carried_marks: Vec<(String, ContextMark)>,
    /// The moves a Jira fetch shows and when it was fetched
    moves: Option<(FetchedMoves, Timestamp)>,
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
        bench,
        domain::{Context, Placement, PullRequest, StatusCategory, ThreadId, Ticket, TicketKey},
        fixtures::builders,
        store::Store,
        sync::{
            ContextSource, PullRequestRef, SourceFuture, SyncService, TicketFetcher,
            tests::subscribe,
        },
    };
    use claims::{assert_ok, assert_some, assert_some_eq};
    use std::{
        future::{pending, ready},
        sync::{
            Mutex as StdMutex,
            atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering},
        },
        time::Duration,
    };
    use tempfile::{TempDir, tempdir};
    use tokio::{
        sync::{Barrier, Notify},
        task,
    };

    fn ts(raw: &str) -> Timestamp {
        assert_ok!(raw.parse())
    }

    fn ticket(key: &str, summary: &str, at: Timestamp) -> Context {
        let key = TicketKey::parse(key).expect("valid key");
        builders::ticket(
            &key,
            summary,
            ("In Progress", StatusCategory::InProgress),
            at,
        )
    }

    fn pr(repo: &str, number: u64, title: &str, at: Timestamp) -> Context {
        Context::PullRequest(PullRequest {
            repo: repo.to_owned(),
            url: format!("https://github.example.test/{repo}/pull/{number}"),
            ..builders::pull_request(("api", number), title, builders::me(), at)
        })
    }

    enum FakeBehavior {
        Ok(SourceFetch),
        Fail(&'static str, Option<Duration>),
        Error(fn() -> SourceError),
        Hang,
        Barrier(Arc<Barrier>, Vec<Context>),
        Gated(Arc<AtomicUsize>, Arc<Notify>, Arc<Notify>, Vec<Context>),
    }

    struct FakeSource(Source, FakeBehavior);

    impl ContextSource for FakeSource {
        fn source(&self) -> Source {
            self.0
        }

        fn fetch(&self) -> SourceFuture<'_, SourceFetch> {
            Box::pin(async move {
                match &self.1 {
                    FakeBehavior::Ok(fetch) => Ok(fetch.clone()),
                    FakeBehavior::Fail(msg, hint) => Err(SourceError::rate_limited(*msg, *hint)),
                    FakeBehavior::Error(error) => Err(error()),
                    FakeBehavior::Hang => pending().await,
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
            })
        }
    }

    /// Reads every key it is asked for as someone else's ticket, unless it fails
    struct FakeFetcher {
        asked: Arc<StdMutex<Vec<Vec<String>>>>,
        fails: bool,
    }

    impl TicketFetcher for FakeFetcher {
        fn fetch_tickets<'a>(&'a self, keys: &'a [TicketKey]) -> SourceFuture<'a, Vec<Ticket>> {
            let asked = keys.iter().map(|key| key.as_str().to_owned()).collect();
            self.asked
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(asked);
            let tickets = keys
                .iter()
                .map(|key| {
                    let Context::Ticket(mut ticket) =
                        ticket(key.as_str(), "Added", Timestamp::UNIX_EPOCH)
                    else {
                        panic!("ticket() builds a ticket");
                    };
                    ticket.not_mine = true;
                    ticket
                })
                .collect();
            Box::pin(ready(if self.fails {
                Err(SourceError::new("Jira is down"))
            } else {
                Ok(tickets)
            }))
        }
    }

    /// Refreshes Jira, which returns OPS-1, with OPS-1 and OPS-9 added by hand
    /// and a pull request only moved
    async fn refresh_with_added(fails: bool) -> (Vec<Vec<String>>, RefreshReport) {
        let (_dir, store) = temp_store().await;
        let at = ts("2026-12-11T10:00:00Z");
        let added = Placement {
            target: None,
            added_at: Some(at),
        };
        for key in ["ticket:OPS-9", "ticket:OPS-1"] {
            assert_ok!(store.set_placement(key, &added).await);
        }
        let moved = Placement {
            target: None,
            added_at: None,
        };
        assert_ok!(store.set_placement("ticket:OPS-5", &moved).await);
        let asked = Arc::new(StdMutex::new(Vec::new()));
        let service = assert_ok!(
            SyncService::builder(store)
                .with_clock(move || at)
                .with_source(FakeSource(
                    Source::Jira,
                    FakeBehavior::Ok(SourceFetch::contexts(vec![ticket("OPS-1", "T1", at)])),
                ))
                .with_ticket_fetcher(FakeFetcher {
                    asked: Arc::clone(&asked),
                    fails,
                })
                .build()
                .await
        );

        let report = assert_ok!(service.refresh_sources(&[Source::Jira]).await);
        let asked = asked.lock().unwrap_or_else(PoisonError::into_inner).clone();
        (asked, report)
    }

    #[tokio::test]
    async fn jira_refresh_reads_added_tickets_it_did_not_return() {
        let (asked, report) = refresh_with_added(false).await;

        assert_eq!(asked, [["OPS-9"]]);
        let mut keys = report
            .snapshot
            .threads
            .iter()
            .flat_map(|thread| &thread.contexts)
            .filter_map(|entry| match &entry.context {
                Context::Ticket(ticket) => Some(ticket.key.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        keys.sort_unstable();
        assert_eq!(keys, ["OPS-1", "OPS-9"]);
    }

    #[tokio::test]
    async fn a_failed_read_of_added_tickets_fails_the_jira_refresh() {
        let (_, report) = refresh_with_added(true).await;

        assert_some_eq!(
            report.outcomes.get(&Source::Jira),
            &SourceOutcome::Failed {
                error: "Jira is down".to_owned(),
                retry_after: None,
            }
        );
        assert_eq!(report.snapshot.threads.len(), 0);
    }

    async fn temp_store() -> (TempDir, Store) {
        let dir = assert_ok!(tempdir());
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

        let mut sub = subscribe(&service);
        assert_eq!(service.snapshot().revision, 0);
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
        let shared = SourceFetch {
            shared_prs: vec![PullRequestRef::new("acme/api", 10)],
            ..SourceFetch::default()
        };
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
        assert_some_eq!(
            report.outcomes.get(&Source::GitHub),
            &SourceOutcome::Failed {
                error: "GitHub rate limit exceeded".to_owned(),
                retry_after: Some(Duration::from_secs(90)),
            }
        );
        let ids = report
            .snapshot
            .threads
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>();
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
            store
                .saved()
                .await
                .contexts
                .iter()
                .filter(|context| matches!(context, Context::PullRequest(_)))
                .count(),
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
        let (_guard, logs) = crate::logging::capture();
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
            spawn(async move { service.refresh().await })
        };

        let (first, entered_wait) = (spawn_refresh(), entered.notified());
        entered_wait.await;
        let (second, third) = (spawn_refresh(), spawn_refresh());
        task::yield_now().await;
        release.notify_one();

        let (r1, r2, r3) = (
            assert_ok!(assert_ok!(first.await)),
            assert_ok!(assert_ok!(second.await)),
            assert_ok!(assert_ok!(third.await)),
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(r1.snapshot.revision, r2.snapshot.revision);
        assert_eq!(r2.snapshot.revision, r3.snapshot.revision);
        let synced = logs.lines_with("Source synced");
        assert_eq!(synced.len(), 1, "{}", logs.text());
        assert!(
            synced[0].contains("source=jira")
                && synced[0].contains("contexts=1 shared_prs=0 changed=true"),
            "{}",
            synced[0]
        );
        assert_eq!(logs.lines_with("Refresh finished").len(), 1);
        assert_eq!(
            logs.lines_with("Waiting for the refresh already running")
                .len(),
            2
        );

        let fourth = spawn_refresh();
        entered.notified().await;
        release.notify_one();
        assert_ok!(assert_ok!(fourth.await));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let synced = logs.lines_with("Source synced");
        assert_eq!(synced.len(), 2, "{}", logs.text());
        assert!(synced[1].contains("changed=false"), "{}", synced[1]);
    }

    #[tokio::test]
    async fn failed_sources_log_their_kind_and_none_of_their_text() {
        use crate::sources::jira::{JiraError, JiraErrorBody};
        use reqwest::StatusCode;

        let (_guard, logs) = crate::logging::capture();
        let (_dir, store) = temp_store().await;
        let at = ts("2026-12-11T10:00:00Z");
        let service = assert_ok!(
            SyncService::builder(store)
                .source_timeout(Duration::from_millis(50))
                .with_clock(move || at)
                .with_source(FakeSource(
                    Source::Jira,
                    FakeBehavior::Error(|| {
                        SourceError::from(JiraError::Status {
                            status: StatusCode::BAD_REQUEST,
                            body: JiraErrorBody {
                                error_messages: vec!["SECRET-BODY-MARKER".to_owned()],
                                ..JiraErrorBody::default()
                            },
                        })
                    }),
                ))
                .with_source(FakeSource(
                    Source::GitHub,
                    FakeBehavior::Error(|| {
                        SourceError::new("SECRET-MESSAGE-MARKER at https://SECRET-URL-MARKER")
                    }),
                ))
                .with_source(FakeSource(Source::Slack, FakeBehavior::Hang))
                .build()
                .await
        );

        let report = assert_ok!(service.refresh().await);

        let jira = report.snapshot.sync_states.get(&Source::Jira);
        assert!(
            jira.and_then(|state| state.last_error.as_deref())
                .is_some_and(|error| error.contains("SECRET-BODY-MARKER")),
            "the inbox still shows the full message"
        );
        let failed = logs.lines_with("Source sync failed");
        assert_eq!(failed.len(), 3, "{}", logs.text());
        for (source, failure) in [
            ("jira", "http_400"),
            ("github", "other"),
            ("slack", "timeout"),
        ] {
            let expected = format!("source={source} failure={failure}");
            assert!(
                failed.iter().any(|line| line.contains(&expected)),
                "{expected}: {failed:#?}"
            );
        }
        assert_eq!(logs.lines_with("Source synced"), Vec::<String>::new());
        assert!(!logs.text().contains("SECRET"), "{}", logs.text());
    }

    #[tokio::test]
    async fn a_refresh_that_cannot_be_saved_logs_no_source_as_synced() {
        let (_guard, logs) = crate::logging::capture();
        let (_dir, store) = temp_store().await;
        let at = ts("2026-12-11T10:00:00Z");
        let fetch = SourceFetch::contexts(vec![ticket("OPS-6", "Never saved", at)]);
        let service = assert_ok!(
            SyncService::builder(store.clone())
                .with_clock(move || at)
                .with_source(FakeSource(Source::Jira, FakeBehavior::Ok(fetch)))
                .build()
                .await
        );
        store.close().await;

        std::assert_matches!(service.refresh().await, Err(SyncError::Store(_)));

        assert_eq!(logs.lines_with("Source synced"), Vec::<String>::new());
        assert_eq!(logs.lines_with("Refresh finished"), Vec::<String>::new());
        let unsaved = logs.lines_with("Could not save a refresh");
        assert_eq!(unsaved.len(), 1, "{}", logs.text());
        assert!(
            unsaved[0].contains("ERROR") && unsaved[0].contains("sources=1 store_error=database"),
            "{}",
            unsaved[0]
        );
        assert_eq!(service.snapshot().threads.len(), 0);
    }

    struct FlippingSource {
        source: Source,
        changed: Arc<AtomicBool>,
        a: SourceFetch,
        b: SourceFetch,
        toggle: AtomicBool,
    }

    impl ContextSource for FlippingSource {
        fn source(&self) -> Source {
            self.source
        }

        fn fetch(&self) -> SourceFuture<'_, SourceFetch> {
            let fetch = if self.changed.load(Ordering::SeqCst) {
                if self.toggle.fetch_xor(true, Ordering::SeqCst) {
                    self.a.clone()
                } else {
                    self.b.clone()
                }
            } else {
                self.a.clone()
            };
            Box::pin(ready(Ok(fetch)))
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
                p.unanswered = vec![builders::message(
                    &builders::person("rev-1", "Reviewer 1"),
                    "Should we cap retries on 429?",
                    base_ts,
                )];
                Context::PullRequest(p)
            })
            .collect()
    }

    fn bench_slack(base_ts: Timestamp) -> SourceFetch {
        let contexts = (1..=200)
            .map(|idx| {
                bench::slack(idx, base_ts, |msg| {
                    format!("Rollout status OPS-{idx} msg {msg}")
                })
            })
            .collect();
        let shared_prs = (1_u64..=30)
            .map(|idx| PullRequestRef::new("acme/backend-service", idx))
            .collect();
        SourceFetch {
            contexts,
            shared_prs,
        }
    }

    #[tokio::test]
    #[ignore = "manual performance benchmark"]
    async fn benchmark_refresh_3_sources_500_contexts() {
        const WARMUP: usize = 5;
        const ITERATIONS: usize = 40;

        let (_dir, store) = temp_store().await;
        let base_ts = ts("2026-12-11T10:00:00Z");

        let changed = Arc::new(AtomicBool::new(true));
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
                    toggle: AtomicBool::new(false),
                })
                .with_source(FlippingSource {
                    source: Source::GitHub,
                    changed: Arc::clone(&changed),
                    a: SourceFetch::contexts(bench_github("v1", base_ts)),
                    b: SourceFetch::contexts(bench_github("v2", base_ts)),
                    toggle: AtomicBool::new(false),
                })
                .with_source(FlippingSource {
                    source: Source::Slack,
                    changed: Arc::clone(&changed),
                    a: bench_slack(base_ts),
                    b: bench_slack(base_ts),
                    toggle: AtomicBool::new(false),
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
        bench::print_stats("refresh_changed_ms", changed_samples);
        bench::print_stats("refresh_unchanged_ms", unchanged_samples);
    }
}
