use crate::{
    domain::{Action, TicketKey},
    engine::latest_merge,
    store::{Source, SourceSyncWrite},
    sync::{
        RefreshReport, SyncService,
        error::{Result, SyncError},
        state::AppliedSourceUpdate,
    },
};
use dioxus::logger::tracing::warn;
use jiff::Timestamp;
use std::sync::PoisonError;

/// An automatic transition together with the merge it covers
struct Due {
    action: Action,
    key: TicketKey,
    merged_at: Timestamp,
}

impl SyncService {
    /// Apply automatic transitions, take up the asks of tickets moved past to
    /// do after a refresh and hand back those of tickets moved back, forget
    /// lapsed statuses and waits, and record reads of read asks, then return
    /// its report with the latest snapshot
    pub(super) async fn apply_automatic_after(
        &self,
        mut report: RefreshReport,
    ) -> Result<RefreshReport> {
        if let Some(snapshot) = self.follow_ticket_moves().await? {
            report.snapshot = snapshot;
        }
        let (version, has_lapsed_waits) = {
            let state = self.inner.lock_state();
            (state.threads_version(), state.has_lapsed_waits())
        };
        let already_maintained = !has_lapsed_waits
            && *self
                .inner
                .maintained_threads_version
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                == Some(version);
        if already_maintained {
            return Ok(report);
        }

        if self.apply_automatic_transitions().await? {
            report.snapshot = self.snapshot();
        }
        if let Some(snapshot) = self.prune_context_marks().await? {
            report.snapshot = snapshot;
        }
        self.prune_waits().await?;
        if let Some(snapshot) = self.record_read_asks().await? {
            report.snapshot = snapshot;
        }
        let final_version = self.inner.lock_state().threads_version();
        *self
            .inner
            .maintained_threads_version
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(final_version);
        Ok(report)
    }

    /// Apply each thread's automatic transitions once per latest merge
    ///
    /// Each attempt is recorded before the transitioner runs, so a crash or
    /// failure never repeats it and the next rebuild offers the manual action
    /// instead. Callers must not hold `refresh_lock`, which the follow-up
    /// Jira refresh takes. Returns whether any transition was attempted.
    async fn apply_automatic_transitions(&self) -> Result<bool> {
        if self.inner.ticket_transitioner.is_none() {
            return Ok(false);
        }
        let _automatic = self.inner.automatic_lock.lock().await;
        let due = self.due_transitions();
        let attempted = !due.is_empty();
        for Due {
            action,
            key,
            merged_at,
        } in due
        {
            let attempted_at = (self.inner.clock)();
            self.inner
                .store
                .record_auto_transition(&key, merged_at, attempted_at)
                .await?;
            self.inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .record_auto_transition(key.clone(), merged_at);

            match self.perform_action(&action).await {
                Ok(_) => {}
                Err(SyncError::ActionFailed { error, .. }) => {
                    warn!(failure = %error.kind(), "Automatic ticket transition failed");
                    self.record_jira_error(format!("Could not move {key} automatically: {error}"))
                        .await?;
                }
                Err(error) => return Err(error),
            }
        }
        if attempted {
            // Publishes the recorded attempts when no Jira refresh followed
            self.inner.mutate_and_rebuild(|_| {});
        }
        Ok(attempted)
    }

    fn due_transitions(&self) -> Vec<Due> {
        let snapshot = self.snapshot();
        if !snapshot
            .threads
            .iter()
            .any(|thread| !thread.automatic.is_empty())
        {
            return Vec::new();
        }
        let state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        snapshot
            .threads
            .iter()
            .filter(|thread| !thread.automatic.is_empty())
            .filter_map(|thread| Some((thread, latest_merge(thread)?)))
            .flat_map(|(thread, merged_at)| {
                thread
                    .automatic
                    .iter()
                    .filter_map(move |action| match action {
                        Action::TransitionTicket { key, .. } => Some(Due {
                            action: action.clone(),
                            key: key.clone(),
                            merged_at,
                        }),
                        Action::ShareForReview { .. }
                        | Action::ShareStack { .. }
                        | Action::MarkReady { .. }
                        | Action::ChangeReviewers { .. } => None,
                    })
            })
            .filter(|due| !state.auto_transition_attempted(&due.key, due.merged_at))
            .collect()
    }

    /// Show `error` as the Jira sync error until the next successful Jira refresh
    async fn record_jira_error(&self, error: String) -> Result<()> {
        self.inner
            .store
            .save_refresh_batch(&[SourceSyncWrite::Failed {
                source: Source::Jira,
                error: &error,
            }])
            .await?;
        self.inner.mutate_and_rebuild(|inputs| {
            inputs.apply_refresh_updates(vec![AppliedSourceUpdate::Failed {
                source: Source::Jira,
                error,
            }]);
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{
            Context, PrState, PullRequest, ReviewDecision, Staging, StatusCategory, Thread,
            ThreadState,
        },
        fixtures::builders,
        store::Store,
        sync::{ContextSource, SourceError, SourceFetch, TicketTransitioner},
    };
    use claims::{assert_ok, assert_some};
    use std::{
        collections::HashMap,
        future::{Future, ready},
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
    };
    use tempfile::{TempDir, tempdir};

    fn ts(raw: &str) -> Timestamp {
        assert_ok!(raw.parse())
    }

    fn key() -> TicketKey {
        assert_some!(TicketKey::parse("OPS-42"))
    }

    fn ticket(status: &str, at: Timestamp) -> Context {
        builders::ticket(
            &key(),
            "Ship feature",
            (status, StatusCategory::InProgress),
            at,
        )
    }

    fn deployed_pr(merged_at: Timestamp) -> Context {
        Context::PullRequest(PullRequest {
            repo: "acme/api".to_owned(),
            state: PrState::Merged,
            review: ReviewDecision::Approved,
            ticket: Some(key()),
            merged_at: Some(merged_at),
            staging: Staging::Deployed,
            ..builders::pull_request(
                ("api", 99),
                "OPS-42: Ship feature",
                builders::me(),
                merged_at,
            )
        })
    }

    /// How the fake Jira answers a transition request
    #[derive(Clone, Copy)]
    enum Outcome {
        Moves,
        /// Succeeds, but QA sends the ticket straight back
        Bounces,
        Fails,
    }

    struct FakeJira {
        status: Mutex<String>,
        outcome: Outcome,
        transitions: Arc<AtomicUsize>,
        at: Timestamp,
    }

    impl ContextSource for FakeJira {
        fn source(&self) -> Source {
            Source::Jira
        }

        fn fetch(&self) -> impl Future<Output = std::result::Result<SourceFetch, SourceError>> {
            let status = self.status.lock().expect("lock").clone();
            ready(Ok(SourceFetch::contexts(vec![ticket(&status, self.at)])))
        }
    }

    impl TicketTransitioner for FakeJira {
        fn transition_ticket(
            &self,
            _key: &TicketKey,
            to_status: &str,
        ) -> impl Future<Output = std::result::Result<(), SourceError>> {
            self.transitions.fetch_add(1, Ordering::SeqCst);
            let result = match self.outcome {
                Outcome::Moves => {
                    to_status.clone_into(&mut self.status.lock().expect("lock"));
                    Ok(())
                }
                Outcome::Bounces => Ok(()),
                Outcome::Fails => Err(SourceError::new("transition not available")),
            };
            ready(result)
        }
    }

    struct FakeGitHub(Vec<Context>);

    impl ContextSource for FakeGitHub {
        fn source(&self) -> Source {
            Source::GitHub
        }

        fn fetch(&self) -> impl Future<Output = std::result::Result<SourceFetch, SourceError>> {
            ready(Ok(SourceFetch::contexts(self.0.clone())))
        }
    }

    async fn service(
        outcome: Outcome,
    ) -> (TempDir, Store, SyncService, Arc<AtomicUsize>, Timestamp) {
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let now = ts("2026-12-11T10:00:00Z");
        let merged_at = ts("2026-12-11T09:00:00Z");
        let transitions = Arc::new(AtomicUsize::new(0));
        let service = assert_ok!(
            SyncService::builder(store.clone())
                .jira_projects(["OPS"])
                .with_clock(move || now)
                .with_jira_action_source(FakeJira {
                    status: Mutex::new("In review".to_owned()),
                    outcome,
                    transitions: Arc::clone(&transitions),
                    at: ts("2026-12-11T08:00:00Z"),
                })
                .with_source(FakeGitHub(vec![deployed_pr(merged_at)]))
                .build()
                .await
        );
        (dir, store, service, transitions, merged_at)
    }

    fn only_thread(report: &RefreshReport) -> &Thread {
        assert_eq!(report.snapshot.threads.len(), 1);
        &report.snapshot.threads[0]
    }

    fn move_to_qa() -> Vec<Action> {
        vec![Action::TransitionTicket {
            key: key(),
            to_status: "QA".to_owned(),
        }]
    }

    #[tokio::test]
    async fn moves_a_staged_ticket_once_and_records_the_attempt() {
        let (_dir, store, service, transitions, merged_at) = service(Outcome::Moves).await;

        let report = assert_ok!(service.refresh().await);

        assert_eq!(transitions.load(Ordering::SeqCst), 1);
        assert_eq!(
            assert_ok!(store.load_auto_transitions().await),
            HashMap::from([(key(), merged_at)])
        );
        let thread = only_thread(&report);
        assert_eq!(thread.actions, Vec::new());
        assert_eq!(thread.automatic, Vec::new());
        assert_eq!(thread.state, ThreadState::Settled { at: merged_at });
        let statuses = thread
            .contexts
            .iter()
            .filter_map(|context| match &context.context {
                Context::Ticket(ticket) => Some(ticket.status.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(statuses, ["QA"]);
    }

    #[tokio::test]
    async fn does_not_repeat_a_transition_the_ticket_bounced_back_from() {
        let (_dir, _store, service, transitions, _) = service(Outcome::Bounces).await;

        assert_ok!(service.refresh().await);
        let report = assert_ok!(service.refresh().await);

        assert_eq!(transitions.load(Ordering::SeqCst), 1);
        let thread = only_thread(&report);
        assert_eq!(thread.actions, move_to_qa());
        assert_eq!(thread.state, ThreadState::Inbox);
    }

    #[tokio::test]
    async fn a_failed_transition_is_recorded_and_left_to_the_user() {
        let (_dir, store, service, transitions, merged_at) = service(Outcome::Fails).await;

        let report = assert_ok!(service.refresh().await);

        assert_eq!(transitions.load(Ordering::SeqCst), 1);
        assert_eq!(
            assert_ok!(store.load_auto_transitions().await),
            HashMap::from([(key(), merged_at)])
        );
        let thread = only_thread(&report);
        assert_eq!(thread.actions, move_to_qa());
        assert_eq!(thread.automatic, Vec::new());
        let jira_error = report
            .snapshot
            .sync_states
            .get(&Source::Jira)
            .and_then(|state| state.last_error.as_deref());
        assert_eq!(
            jira_error,
            Some("Could not move OPS-42 automatically: transition not available")
        );

        assert_ok!(service.refresh_source(Source::GitHub).await);
        assert_eq!(transitions.load(Ordering::SeqCst), 1);
    }
}
