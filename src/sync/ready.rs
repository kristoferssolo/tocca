//! Marks the user's drafts ready for review and shares them in one step.

use crate::{
    domain::ReviewerChange,
    store::Source,
    sync::{
        ActionOutcome, SyncService,
        error::{Result, SyncError},
        reviewers::AskAgain,
        source::ErasedDraftFinisher,
    },
};

impl SyncService {
    /// Marks the drafts among pull requests `numbers` of `repo` ready for
    /// review, bottom first, applies `reviewers` to each, then posts all of
    /// them for review if `share`.
    ///
    /// Nobody is asked and nothing is posted unless every one is ready. Those marked before a
    /// failure stay ready, and the refresh that follows either way offers
    /// what is left to do.
    pub(super) async fn finish_drafts(
        &self,
        repo: &str,
        numbers: &[u64],
        share: bool,
        reviewers: &ReviewerChange,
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
        if result.is_ok() {
            result = self
                .change_reviewers(repo, numbers, reviewers, AskAgain::Drafts)
                .await;
        }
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
        for &number in numbers {
            self.call_source(Source::GitHub, finisher.mark_ready(repo, number))
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{Action, Context, PrState, PullRequest, ReviewState, Reviewer, ReviewerOptions},
        fixtures::builders,
        store::Store,
        sync::{
            ContextSource, DraftFinisher, ReviewRequester, ReviewSharer, SharePullRequest,
            SourceError, SourceFetch, tests::open_store,
        },
    };
    use claims::{assert_err, assert_ok, assert_some};
    use jiff::Timestamp;
    use rstest::rstest;
    use std::{
        assert_matches,
        future::{Future, ready},
        sync::{Arc, Mutex, PoisonError},
    };
    use tempfile::TempDir;

    const REPO: &str = "acme/api";

    /// Pull requests by number, bottom first, and what was asked of them
    #[derive(Clone, Default)]
    struct World(Arc<Mutex<WorldState>>);

    #[derive(Default)]
    struct WorldState {
        ready: Vec<u64>,
        posts: Vec<Vec<u64>>,
        changes: Vec<(u64, ReviewerChange)>,
        /// Whether the bottom one is open, with a review by Dace
        reviewed: bool,
        refuses_ready: Option<u64>,
        refuses_changes: bool,
        refuses_posts: bool,
    }

    impl World {
        fn with<T>(&self, read: impl FnOnce(&mut WorldState) -> T) -> T {
            read(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
        }

        /// Two stacked pull requests, drafts until marked ready. Elza is asked
        /// to review the bottom one already.
        fn pull_requests(&self) -> Vec<Context> {
            let (ready, reviewed) = self.with(|world| (world.ready.clone(), world.reviewed));
            [(10, "bottom", "main"), (11, "top", "bottom")]
                .map(|(number, head, base)| {
                    Context::PullRequest(PullRequest {
                        repo: REPO.to_owned(),
                        state: if ready.contains(&number) || (reviewed && number == 10) {
                            PrState::Open
                        } else {
                            PrState::Draft
                        },
                        head_branch: head.to_owned(),
                        base_branch: base.to_owned(),
                        reviewers: [
                            (true, builders::elza(), ReviewState::Waiting),
                            (
                                reviewed,
                                builders::person("dace", "Dace"),
                                ReviewState::Approved,
                            ),
                        ]
                        .into_iter()
                        .filter(|(listed, ..)| *listed && number == 10)
                        .map(|(_, person, state)| Reviewer { person, state })
                        .collect(),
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

    impl ReviewRequester for FakeGitHub {
        fn reviewer_options(
            &self,
            _repo: &str,
        ) -> impl Future<Output = std::result::Result<ReviewerOptions, SourceError>> {
            ready(Ok(ReviewerOptions::default()))
        }

        fn change_reviewers(
            &self,
            _repo: &str,
            number: u64,
            change: &ReviewerChange,
        ) -> impl Future<Output = std::result::Result<(), SourceError>> {
            ready(self.0.with(|world| {
                if world.refuses_changes {
                    return Err(SourceError::new("not a collaborator"));
                }
                world.changes.push((number, change.clone()));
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
            reviewers: ReviewerChange::default(),
        }
    }

    fn change(ask: &[&str], withdraw: &[&str]) -> ReviewerChange {
        let owned = |logins: &[&str]| logins.iter().copied().map(str::to_owned).collect();
        ReviewerChange {
            ask: owned(ask),
            withdraw: owned(withdraw),
        }
    }

    fn mark_ready_and_ask(numbers: &[u64]) -> Action {
        Action::MarkReady {
            repo: REPO.to_owned(),
            numbers: numbers.to_vec(),
            share: true,
            reviewers: change(&["dace", "elza"], &[]),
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
    #[case::one(&[10], vec![mark_ready(&[11], true)], vec![(10, change(&["dace"], &[]))])]
    #[case::stack(
        &[10, 11],
        Vec::new(),
        vec![(10, change(&["dace"], &[])), (11, change(&["dace", "elza"], &[]))]
    )]
    #[tokio::test]
    async fn one_action_marks_ready_asks_and_posts_once(
        #[case] numbers: &[u64],
        #[case] left: Vec<Action>,
        #[case] changes: Vec<(u64, ReviewerChange)>,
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

        let outcome = assert_ok!(service.perform_action(&mark_ready_and_ask(numbers)).await);

        assert!(outcome.refresh_succeeded());
        assert_some!(outcome.refresh);
        assert_eq!(world.with(|world| world.ready.clone()), numbers);
        assert_eq!(world.with(|world| world.changes.clone()), changes);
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
    async fn nothing_is_posted_when_reviewers_cannot_be_asked() {
        let world = World::default();
        world.with(|world| world.refuses_changes = true);
        let (_dir, service) = service(&world, true).await;

        assert_err!(service.perform_action(&mark_ready_and_ask(&[10])).await);

        assert_eq!(world.with(|world| world.ready.clone()), [10]);
        assert!(world.with(|world| world.posts.is_empty()));
    }

    #[tokio::test]
    async fn a_stack_asks_nobody_again_who_reviewed_an_open_member() {
        let world = World::default();
        world.with(|world| world.reviewed = true);
        let (_dir, service) = service(&world, true).await;

        assert_ok!(service.perform_action(&mark_ready_and_ask(&[10, 11])).await);
        assert_eq!(
            world.with(|world| world.changes.clone()),
            [(11, change(&["dace", "elza"], &[]))]
        );

        let again = Action::ChangeReviewers {
            repo: REPO.to_owned(),
            number: 10,
            change: change(&["dace"], &[]),
        };
        assert_ok!(service.perform_action(&again).await);
        assert_eq!(
            world.with(|world| world.changes.last().cloned()),
            Some((10, change(&["dace"], &[])))
        );
    }

    #[tokio::test]
    async fn changing_reviewers_skips_what_already_holds() {
        let world = World::default();
        let (_dir, service) = service(&world, true).await;
        let action = Action::ChangeReviewers {
            repo: REPO.to_owned(),
            number: 10,
            change: change(&["dace"], &["elza", "rihards"]),
        };

        let outcome = assert_ok!(service.perform_action(&action).await);

        assert!(outcome.refresh_succeeded());
        assert_eq!(
            world.with(|world| world.changes.clone()),
            [(10, change(&["dace"], &["elza"]))]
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
