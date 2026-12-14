use crate::{
    domain::Action,
    store::Source,
    sync::{
        SourceOutcome, SyncService,
        error::{Result, SourceError, SyncError},
        source::SharePullRequest,
        state::InboxSnapshot,
    },
};
use std::{
    slice,
    sync::{Arc, PoisonError},
};
use tokio::time;

/// Result of executing a remote [`Action`] and refreshing its source
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionOutcome {
    /// External source that handled the action
    pub source: Source,
    /// Outcome of the follow-up single-source refresh, if that source is registered for fetching
    pub refresh: Option<SourceOutcome>,
    /// Latest inbox snapshot after the action and follow-up refresh
    pub snapshot: Arc<InboxSnapshot>,
}

impl ActionOutcome {
    /// Return true when the follow-up refresh succeeded or was not configured
    #[must_use]
    pub const fn refresh_succeeded(&self) -> bool {
        !matches!(self.refresh, Some(SourceOutcome::Failed { .. }))
    }
}

impl SyncService {
    /// Execute a one-click [`Action`] against its source and refresh just that source
    ///
    /// - [`Action::TransitionTicket`] calls the configured Jira transitioner
    ///   and refreshes [`Source::Jira`].
    /// - [`Action::ShareForReview`] posts via the configured review sharer,
    ///   persists the pull request in `shared_prs`, and refreshes [`Source::Slack`].
    /// - [`Action::ShareStack`] does the same with every member of the stack in
    ///   one post.
    ///
    /// # Errors
    ///
    /// Returns [`SyncError::SourceNotConfigured`] if the required action target
    /// is not registered, [`SyncError::ActionFailed`] if the remote call fails
    /// or times out, or [`SyncError::Store`] if local persistence fails.
    pub async fn perform_action(&self, action: &Action) -> Result<ActionOutcome> {
        match action {
            Action::TransitionTicket { key, to_status } => {
                let transitioner = self
                    .inner
                    .ticket_transitioner
                    .as_ref()
                    .map(Arc::clone)
                    .ok_or(SyncError::SourceNotConfigured(Source::Jira))?;

                let timeout = self.inner.source_timeout;
                match time::timeout(timeout, transitioner.transition_ticket(key, to_status)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        return Err(SyncError::ActionFailed {
                            source: Source::Jira,
                            error,
                        });
                    }
                    Err(_) => {
                        return Err(SyncError::ActionFailed {
                            source: Source::Jira,
                            error: SourceError::timeout(Source::Jira, timeout),
                        });
                    }
                }

                self.finish_action_refresh(Source::Jira).await
            }
            Action::ShareForReview { repo, number } => {
                self.share_for_review(repo, slice::from_ref(number)).await
            }
            Action::ShareStack { repo, numbers } => self.share_for_review(repo, numbers).await,
        }
    }

    /// Posts pull requests `numbers` of `repo` in one review message, then
    /// records each as shared
    async fn share_for_review(&self, repo: &str, numbers: &[u64]) -> Result<ActionOutcome> {
        let sharer = self
            .inner
            .review_sharer
            .as_ref()
            .map(Arc::clone)
            .ok_or(SyncError::SourceNotConfigured(Source::Slack))?;

        let prs = self.build_share_payload(repo, numbers);
        let timeout = self.inner.source_timeout;
        match time::timeout(timeout, sharer.share_for_review(&prs)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                return Err(SyncError::ActionFailed {
                    source: Source::Slack,
                    error,
                });
            }
            Err(_) => {
                return Err(SyncError::ActionFailed {
                    source: Source::Slack,
                    error: SourceError::timeout(Source::Slack, timeout),
                });
            }
        }

        let shared_at = (self.inner.clock)();
        for &number in numbers {
            self.inner
                .store
                .mark_pr_shared(repo, number, shared_at)
                .await?;
        }

        if self.inner.sources.contains_key(&Source::Slack) {
            {
                let mut state = self
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                for &number in numbers {
                    state.mark_pr_shared(repo, number);
                }
            }
            self.finish_action_refresh(Source::Slack).await
        } else {
            let snapshot = self.inner.mutate_and_rebuild(|inputs| {
                for &number in numbers {
                    inputs.mark_pr_shared(repo, number);
                }
            });
            Ok(ActionOutcome {
                source: Source::Slack,
                refresh: None,
                snapshot,
            })
        }
    }

    fn build_share_payload(&self, repo: &str, numbers: &[u64]) -> Vec<SharePullRequest> {
        let state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        numbers
            .iter()
            .map(|&number| {
                let pr = state.find_pull_request(repo, number);
                SharePullRequest {
                    repo: repo.to_owned(),
                    number,
                    title: pr.map(|pr| pr.title.clone()),
                    url: pr.map(|pr| pr.url.clone()),
                }
            })
            .collect()
    }

    async fn finish_action_refresh(&self, source: Source) -> Result<ActionOutcome> {
        if !self.inner.sources.contains_key(&source) {
            return Ok(ActionOutcome {
                source,
                refresh: None,
                snapshot: self.snapshot(),
            });
        }
        let mut report = self.inner.refresh_selected(&[source]).await?;
        let refresh = report.outcomes.remove(&source);
        Ok(ActionOutcome {
            source,
            refresh,
            snapshot: report.snapshot,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{
            Checks, Context, Discussion, Person, PrRole, PrState, PullRequest, Relations,
            ReviewDecision, Staging, StatusCategory, Ticket, TicketKey,
        },
        store::Store,
        sync::{ContextSource, ReviewSharer, SourceFetch, TicketTransitioner},
    };
    use claims::{assert_err, assert_none, assert_ok, assert_some, assert_some_eq};
    use jiff::Timestamp;
    use std::{
        future::{Future, ready},
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
        },
    };
    use tempfile::{TempDir, tempdir};

    fn ts(raw: &str) -> Timestamp {
        assert_ok!(raw.parse())
    }

    fn ticket(key: &str, status: &str, at: Timestamp) -> Context {
        Context::Ticket(Ticket {
            key: TicketKey::parse(key).expect("valid key"),
            summary: "Ship feature".to_owned(),
            status: status.to_owned(),
            category: StatusCategory::InProgress,
            url: format!("https://jira.example.test/browse/{key}"),
            updated_at: at,
            discussion: Discussion::default(),
            relations: Relations::default(),
            not_mine: false,
            unavailable: None,
        })
    }

    fn authored_pr(repo: &str, number: u64, key: Option<&str>, at: Timestamp) -> Context {
        Context::PullRequest(PullRequest {
            repo: repo.to_owned(),
            number,
            title: format!("PR #{number}"),
            url: format!("https://github.example.test/{repo}/pull/{number}"),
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
            ticket: key.and_then(TicketKey::parse),
            updated_at: at,
            merged_at: None,
            head_branch: String::new(),
            base_branch: String::new(),
            staging: Staging::Untracked,
        })
    }

    struct FakeJira {
        status: Mutex<String>,
        fetch_calls: Arc<AtomicUsize>,
        at: Timestamp,
    }

    impl ContextSource for FakeJira {
        fn source(&self) -> Source {
            Source::Jira
        }

        fn fetch(&self) -> impl Future<Output = std::result::Result<SourceFetch, SourceError>> {
            self.fetch_calls.fetch_add(1, Ordering::SeqCst);
            let status = self.status.lock().expect("lock").clone();
            ready(Ok(SourceFetch::contexts(vec![ticket(
                "OPS-42", &status, self.at,
            )])))
        }
    }

    impl TicketTransitioner for FakeJira {
        fn transition_ticket(
            &self,
            _key: &TicketKey,
            to_status: &str,
        ) -> impl Future<Output = std::result::Result<(), SourceError>> {
            to_status.clone_into(&mut self.status.lock().expect("lock"));
            ready(Ok(()))
        }
    }

    struct CountingSource {
        source: Source,
        fetch_calls: Arc<AtomicUsize>,
        contexts: Vec<Context>,
    }

    impl ContextSource for CountingSource {
        fn source(&self) -> Source {
            self.source
        }

        fn fetch(&self) -> impl Future<Output = std::result::Result<SourceFetch, SourceError>> {
            self.fetch_calls.fetch_add(1, Ordering::SeqCst);
            ready(Ok(SourceFetch::contexts(self.contexts.clone())))
        }
    }

    struct FakeSlack {
        shared: Arc<Mutex<Vec<Vec<SharePullRequest>>>>,
        fetch_calls: Arc<AtomicUsize>,
    }

    impl ContextSource for FakeSlack {
        fn source(&self) -> Source {
            Source::Slack
        }

        fn fetch(&self) -> impl Future<Output = std::result::Result<SourceFetch, SourceError>> {
            self.fetch_calls.fetch_add(1, Ordering::SeqCst);
            ready(Ok(SourceFetch::default()))
        }
    }

    impl ReviewSharer for FakeSlack {
        fn share_for_review(
            &self,
            prs: &[SharePullRequest],
        ) -> impl Future<Output = std::result::Result<(), SourceError>> {
            self.shared.lock().expect("lock").push(prs.to_vec());
            ready(Ok(()))
        }
    }

    struct FailingSharer;

    impl ReviewSharer for FailingSharer {
        fn share_for_review(
            &self,
            _prs: &[SharePullRequest],
        ) -> impl Future<Output = std::result::Result<(), SourceError>> {
            ready(Err(SourceError::new("channel_not_found")))
        }
    }

    async fn temp_store() -> (TempDir, Store) {
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        (dir, store)
    }

    #[tokio::test]
    async fn transition_and_share_actions_refresh_only_their_own_source() {
        let (_dir, store) = temp_store().await;
        let now = ts("2026-12-11T10:00:00Z");

        assert_ok!(
            store
                .save_sync_snapshot(Source::Jira, &[ticket("OPS-42", "Building", now)], now)
                .await
        );
        assert_ok!(
            store
                .save_sync_snapshot(
                    Source::GitHub,
                    &[authored_pr("acme/api", 99, Some("OPS-42"), now)],
                    now,
                )
                .await
        );

        let jira_fetches = Arc::new(AtomicUsize::new(0));
        let github_fetches = Arc::new(AtomicUsize::new(0));
        let slack_fetches = Arc::new(AtomicUsize::new(0));
        let shared_calls = Arc::new(Mutex::new(Vec::new()));

        let service = assert_ok!(
            SyncService::builder(store.clone())
                .jira_projects(["OPS"])
                .with_clock(move || now)
                .with_jira_action_source(FakeJira {
                    status: Mutex::new("Building".to_owned()),
                    fetch_calls: Arc::clone(&jira_fetches),
                    at: now,
                })
                .with_source(CountingSource {
                    source: Source::GitHub,
                    fetch_calls: Arc::clone(&github_fetches),
                    contexts: vec![authored_pr("acme/api", 99, Some("OPS-42"), now)],
                })
                .with_slack_action_source(FakeSlack {
                    shared: Arc::clone(&shared_calls),
                    fetch_calls: Arc::clone(&slack_fetches),
                })
                .build()
                .await
        );

        let key = assert_some!(TicketKey::parse("OPS-42"));
        let transition_outcome = assert_ok!(
            service
                .perform_action(&Action::TransitionTicket {
                    key,
                    to_status: "In review".to_owned(),
                })
                .await
        );
        assert!(transition_outcome.refresh_succeeded());
        assert_eq!(jira_fetches.load(Ordering::SeqCst), 1);
        assert_eq!(github_fetches.load(Ordering::SeqCst), 0);
        assert_eq!(slack_fetches.load(Ordering::SeqCst), 0);
        assert_eq!(
            transition_outcome.snapshot.threads[0].actions,
            vec![Action::ShareForReview {
                repo: "acme/api".to_owned(),
                number: 99,
            }]
        );

        let share_outcome = assert_ok!(
            service
                .perform_action(&Action::ShareForReview {
                    repo: "acme/api".to_owned(),
                    number: 99,
                })
                .await
        );
        assert!(share_outcome.refresh_succeeded());
        assert_eq!(jira_fetches.load(Ordering::SeqCst), 1);
        assert_eq!(github_fetches.load(Ordering::SeqCst), 0);
        assert_eq!(slack_fetches.load(Ordering::SeqCst), 1);
        assert_eq!(share_outcome.snapshot.threads[0].actions, Vec::new());

        let recorded = shared_calls.lock().expect("lock").clone();
        assert_eq!(
            recorded,
            [[SharePullRequest {
                repo: "acme/api".to_owned(),
                number: 99,
                title: Some("PR #99".to_owned()),
                url: Some("https://github.example.test/acme/api/pull/99".to_owned()),
            }]]
        );
        assert_some_eq!(assert_ok!(store.shared_pr_at("acme/api", 99).await), now);
    }

    #[tokio::test]
    async fn sharing_a_stack_posts_once_and_marks_every_member_shared() {
        let (_dir, store) = temp_store().await;
        let now = ts("2026-12-11T10:00:00Z");
        let stacked =
            |number, head: &str, base: &str| match authored_pr("acme/api", number, None, now) {
                Context::PullRequest(pr) => Context::PullRequest(PullRequest {
                    head_branch: head.to_owned(),
                    base_branch: base.to_owned(),
                    ..pr
                }),
                other => other,
            };
        let prs = [stacked(10, "bottom", "main"), stacked(11, "top", "bottom")];
        assert_ok!(store.save_sync_snapshot(Source::GitHub, &prs, now).await);
        let shared_calls = Arc::new(Mutex::new(Vec::new()));
        let slack_fetches = Arc::new(AtomicUsize::new(0));
        let service = assert_ok!(
            SyncService::builder(store.clone())
                .with_clock(move || now)
                .with_slack_action_source(FakeSlack {
                    shared: Arc::clone(&shared_calls),
                    fetch_calls: Arc::clone(&slack_fetches),
                })
                .build()
                .await
        );
        let stack = Action::ShareStack {
            repo: "acme/api".to_owned(),
            numbers: vec![10, 11],
        };
        let offered: Vec<Action> = service
            .snapshot()
            .threads
            .iter()
            .flat_map(|thread| thread.actions.clone())
            .collect();
        assert_eq!(offered, [stack.clone(), stack.clone()]);

        let outcome = assert_ok!(service.perform_action(&stack).await);

        let recorded = shared_calls.lock().expect("lock").clone();
        let posted: Vec<Vec<u64>> = recorded
            .iter()
            .map(|post| post.iter().map(|pr| pr.number).collect())
            .collect();
        assert_eq!(posted, [[10, 11]]);
        for number in [10, 11] {
            assert_some_eq!(
                assert_ok!(store.shared_pr_at("acme/api", number).await),
                now
            );
        }
        assert!(
            outcome
                .snapshot
                .threads
                .iter()
                .all(|thread| thread.actions.is_empty())
        );
    }

    #[tokio::test]
    async fn action_against_unconfigured_source_returns_error() {
        let (_dir, store) = temp_store().await;
        let service = assert_ok!(SyncService::builder(store).build().await);
        let key = assert_some!(TicketKey::parse("OPS-1"));

        let err = assert_err!(
            service
                .perform_action(&Action::TransitionTicket {
                    key,
                    to_status: "In review".to_owned(),
                })
                .await
        );
        assert!(matches!(err, SyncError::SourceNotConfigured(Source::Jira)));
    }

    #[tokio::test]
    async fn failed_share_action_does_not_record_shared_pr_or_refresh() {
        let (_dir, store) = temp_store().await;
        let slack_fetches = Arc::new(AtomicUsize::new(0));
        let service = assert_ok!(
            SyncService::builder(store.clone())
                .with_source(CountingSource {
                    source: Source::Slack,
                    fetch_calls: Arc::clone(&slack_fetches),
                    contexts: Vec::new(),
                })
                .with_review_sharer(FailingSharer)
                .build()
                .await
        );

        let err = assert_err!(
            service
                .perform_action(&Action::ShareForReview {
                    repo: "acme/api".to_owned(),
                    number: 77,
                })
                .await
        );
        assert!(matches!(
            err,
            SyncError::ActionFailed {
                source: Source::Slack,
                ..
            }
        ));
        assert_eq!(slack_fetches.load(Ordering::SeqCst), 0);
        assert_none!(assert_ok!(store.shared_pr_at("acme/api", 77).await));
    }
}
