//! Marks the user's drafts ready for review and shares them in one step.

use crate::{
    store::Source,
    sync::{
        ActionOutcome, SyncService,
        error::{Result, SourceError, SyncError},
        source::ErasedDraftFinisher,
    },
};
use tokio::time;

impl SyncService {
    /// Marks the drafts among pull requests `numbers` of `repo` ready for
    /// review, bottom first, then posts all of them for review if `share`.
    ///
    /// Nothing is posted unless every one is ready. Those marked before a
    /// failure stay ready, and the refresh that follows either way offers
    /// what is left to do.
    pub(super) async fn finish_drafts(
        &self,
        repo: &str,
        numbers: &[u64],
        share: bool,
    ) -> Result<ActionOutcome> {
        // Marking a draft ready notifies its reviewers, so find out first
        // that the post can follow
        if share && self.inner.review_sharer.is_none() {
            return Err(SyncError::SourceNotConfigured(Source::Slack));
        }
        let finisher = self
            .inner
            .draft_finisher
            .as_deref()
            .ok_or(SyncError::SourceNotConfigured(Source::GitHub))?;
        let mut result = self.mark_ready(finisher, repo, numbers).await;
        if share && result.is_ok() {
            result = self.post_for_review(repo, numbers).await;
        }

        let refreshed = self
            .inner
            .refresh_selected(&[Source::GitHub, Source::Slack])
            .await;
        result?;
        let mut report = refreshed?;
        Ok(ActionOutcome {
            source: Source::GitHub,
            refresh: report.outcomes.remove(&Source::GitHub),
            snapshot: report.snapshot,
        })
    }

    async fn mark_ready(
        &self,
        finisher: &dyn ErasedDraftFinisher,
        repo: &str,
        numbers: &[u64],
    ) -> Result<()> {
        let timeout = self.inner.source_timeout;
        for &number in numbers {
            time::timeout(timeout, finisher.mark_ready(repo, number))
                .await
                .unwrap_or_else(|_| Err(SourceError::timeout(Source::GitHub, timeout)))
                .map_err(|error| SyncError::ActionFailed {
                    source: Source::GitHub,
                    error,
                })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{Action, Context, PrState, PullRequest},
        fixtures::builders,
        store::Store,
        sync::{ContextSource, DraftFinisher, ReviewSharer, SharePullRequest, SourceFetch},
    };
    use claims::{assert_err, assert_ok, assert_some};
    use jiff::Timestamp;
    use rstest::rstest;
    use std::{
        assert_matches,
        future::{Future, ready},
        sync::{Arc, Mutex, PoisonError},
    };
    use tempfile::{TempDir, tempdir};

    const REPO: &str = "acme/api";

    /// Pull requests by number, bottom first, and what was asked of them
    #[derive(Clone, Default)]
    struct World(Arc<Mutex<WorldState>>);

    #[derive(Default)]
    struct WorldState {
        ready: Vec<u64>,
        posts: Vec<Vec<u64>>,
        refuses_ready: Option<u64>,
        refuses_posts: bool,
    }

    impl World {
        fn with<T>(&self, read: impl FnOnce(&mut WorldState) -> T) -> T {
            read(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
        }

        /// Two stacked pull requests, drafts until marked ready
        fn pull_requests(&self) -> Vec<Context> {
            let ready = self.with(|world| world.ready.clone());
            [(10, "bottom", "main"), (11, "top", "bottom")]
                .map(|(number, head, base)| {
                    Context::PullRequest(PullRequest {
                        repo: REPO.to_owned(),
                        state: if ready.contains(&number) {
                            PrState::Open
                        } else {
                            PrState::Draft
                        },
                        head_branch: head.to_owned(),
                        base_branch: base.to_owned(),
                        ..builders::pull_request(
                            ("api", number),
                            &format!("PR #{number}"),
                            builders::me(),
                            Timestamp::UNIX_EPOCH,
                        )
                    })
                })
                .to_vec()
        }
    }

    struct FakeGitHub(World);

    impl ContextSource for FakeGitHub {
        fn source(&self) -> Source {
            Source::GitHub
        }

        fn fetch(&self) -> impl Future<Output = std::result::Result<SourceFetch, SourceError>> {
            ready(Ok(SourceFetch::contexts(self.0.pull_requests())))
        }
    }

    impl DraftFinisher for FakeGitHub {
        fn mark_ready(
            &self,
            _repo: &str,
            number: u64,
        ) -> impl Future<Output = std::result::Result<(), SourceError>> {
            ready(self.0.with(|world| {
                if world.refuses_ready == Some(number) {
                    return Err(SourceError::new("no write access"));
                }
                world.ready.push(number);
                Ok(())
            }))
        }
    }

    struct FakeSlack(World);

    impl ReviewSharer for FakeSlack {
        fn share_for_review(
            &self,
            prs: &[SharePullRequest],
        ) -> impl Future<Output = std::result::Result<(), SourceError>> {
            ready(self.0.with(|world| {
                if world.refuses_posts {
                    return Err(SourceError::new("channel_not_found"));
                }
                world.posts.push(prs.iter().map(|pr| pr.number).collect());
                Ok(())
            }))
        }
    }

    async fn open_store() -> (TempDir, Store) {
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        (dir, store)
    }

    async fn service(world: &World, slack: bool) -> (TempDir, SyncService) {
        let (dir, store) = open_store().await;
        (dir, service_on(store, world, slack).await)
    }

    async fn service_on(store: Store, world: &World, slack: bool) -> SyncService {
        let mut builder =
            SyncService::builder(store).with_github_action_source(FakeGitHub(world.clone()));
        if slack {
            builder = builder.with_review_sharer(FakeSlack(world.clone()));
        }
        let service = assert_ok!(builder.build().await);
        assert_ok!(service.inner.refresh_selected(&[Source::GitHub]).await);
        service
    }

    fn mark_ready(numbers: &[u64], share: bool) -> Action {
        Action::MarkReady {
            repo: REPO.to_owned(),
            numbers: numbers.to_vec(),
            share,
        }
    }

    /// The fixes and draft offers in the current snapshot
    fn offers(service: &SyncService) -> (Vec<Action>, Vec<Action>) {
        let snapshot = service.snapshot();
        let mut threads = snapshot.threads.iter().collect::<Vec<_>>();
        threads.sort_by_key(|thread| thread.id.clone());
        (
            threads.iter().flat_map(|t| t.actions.clone()).collect(),
            threads.iter().flat_map(|t| t.ready.clone()).collect(),
        )
    }

    #[rstest]
    #[case::one(&[10], vec![mark_ready(&[11], true)])]
    #[case::stack(&[10, 11], Vec::new())]
    #[tokio::test]
    async fn one_action_marks_ready_and_posts_once(
        #[case] numbers: &[u64],
        #[case] left: Vec<Action>,
    ) {
        let world = World::default();
        let (_dir, service) = service(&world, true).await;
        let stack = mark_ready(&[10, 11], true);
        assert_eq!(
            offers(&service),
            (
                Vec::new(),
                vec![
                    stack.clone(),
                    mark_ready(&[10], true),
                    stack,
                    mark_ready(&[11], true)
                ]
            )
        );

        let outcome = assert_ok!(service.perform_action(&mark_ready(numbers, true)).await);

        assert!(outcome.refresh_succeeded());
        assert_some!(outcome.refresh);
        assert_eq!(world.with(|world| world.ready.clone()), numbers);
        assert_eq!(world.with(|world| world.posts.clone()), [numbers]);
        assert_eq!(offers(&service), (Vec::new(), left));
    }

    #[tokio::test]
    async fn a_draft_shared_before_is_only_marked_ready() {
        let world = World::default();
        let (_dir, store) = open_store().await;
        assert_ok!(
            store
                .mark_pr_shared("Acme/API", 10, Timestamp::UNIX_EPOCH)
                .await
        );
        let service = service_on(store, &world, true).await;
        let (_, ready) = offers(&service);
        assert_eq!(ready, [mark_ready(&[10], false), mark_ready(&[11], true)]);

        assert_ok!(service.perform_action(&mark_ready(&[10], false)).await);

        assert_eq!(world.with(|world| world.ready.clone()), [10]);
        assert!(world.with(|world| world.posts.is_empty()));
    }

    #[tokio::test]
    async fn a_failed_post_leaves_the_share_to_retry() {
        let world = World::default();
        world.with(|world| world.refuses_posts = true);
        let (_dir, service) = service(&world, true).await;

        let error = assert_err!(service.perform_action(&mark_ready(&[10], true)).await);

        assert_matches!(
            error,
            SyncError::ActionFailed {
                source: Source::Slack,
                ..
            }
        );
        let (actions, _) = offers(&service);
        assert_eq!(
            actions,
            [Action::ShareForReview {
                repo: REPO.to_owned(),
                number: 10
            }]
        );
    }

    #[tokio::test]
    async fn a_stack_is_not_posted_unless_every_member_is_ready() {
        let world = World::default();
        world.with(|world| world.refuses_ready = Some(11));
        let (_dir, service) = service(&world, true).await;

        let error = assert_err!(service.perform_action(&mark_ready(&[10, 11], true)).await);

        assert_matches!(
            error,
            SyncError::ActionFailed {
                source: Source::GitHub,
                ..
            }
        );
        assert!(world.with(|world| world.posts.is_empty()));
        let (_, ready) = offers(&service);
        assert_eq!(
            ready,
            [mark_ready(&[10, 11], true), mark_ready(&[11], true)]
        );
    }

    #[tokio::test]
    async fn drafts_stay_drafts_without_slack_to_share_in() {
        let world = World::default();
        let (_dir, service) = service(&world, false).await;
        let error = assert_err!(service.perform_action(&mark_ready(&[10], true)).await);
        assert_matches!(error, SyncError::SourceNotConfigured(Source::Slack));
        assert!(world.with(|world| world.ready.is_empty()));
    }
}
