//! Asks people to review the user's pull requests.

use crate::{
    domain::{PrState, ReviewState, ReviewerChange, ReviewerOptions},
    store::Source,
    sync::{
        ActionOutcome, SyncService,
        error::{Result, SyncError},
        source::ErasedReviewRequester,
    },
};
use std::sync::Arc;

/// Where asking someone who already reviewed asks them again
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AskAgain {
    Always,
    /// Only on drafts. An open pull request in a stack keeps its reviews.
    Drafts,
}

impl SyncService {
    /// Who can review pull requests of `repo`, an `owner/name`
    ///
    /// # Errors
    ///
    /// [`SyncError::SourceNotConfigured`] without GitHub, or
    /// [`SyncError::ActionFailed`] when GitHub does not answer.
    pub async fn reviewer_options(&self, repo: &str) -> Result<ReviewerOptions> {
        let requester = self.review_requester()?;
        self.call_source(Source::GitHub, requester.reviewer_options(repo))
            .await
    }

    /// Applies `change` to pull request `number` of `repo`, then refreshes
    /// GitHub either way, as a failure can leave part of it applied
    pub(super) async fn update_reviewers(
        &self,
        repo: &str,
        number: u64,
        change: &ReviewerChange,
    ) -> Result<ActionOutcome> {
        let changed = self
            .change_reviewers(repo, &[number], change, AskAgain::Always)
            .await;
        let outcome = self.finish_action_refresh(Source::GitHub).await;
        changed?;
        outcome
    }

    /// Applies `change` to each of pull requests `numbers` of `repo`, leaving
    /// out what already holds there. The caller refreshes GitHub.
    pub(super) async fn change_reviewers(
        &self,
        repo: &str,
        numbers: &[u64],
        change: &ReviewerChange,
        again: AskAgain,
    ) -> Result<()> {
        if change.is_empty() {
            return Ok(());
        }
        let requester = self.review_requester()?;
        for &number in numbers {
            let change = self.missing(repo, number, change, again);
            if change.is_empty() {
                continue;
            }
            self.call_source(
                Source::GitHub,
                requester.change_reviewers(repo, number, &change),
            )
            .await?;
        }
        Ok(())
    }

    /// The part of `change` that pull request `number` does not have yet
    fn missing(
        &self,
        repo: &str,
        number: u64,
        change: &ReviewerChange,
        again: AskAgain,
    ) -> ReviewerChange {
        let (open, reviewers) = self
            .inner
            .lock_state()
            .find_pull_request(repo, number)
            .map_or_else(Default::default, |pr| {
                (pr.state == PrState::Open, pr.reviewers.clone())
            });
        let keeps_reviews = open && again == AskAgain::Drafts;
        let waiting = |login: &String| {
            reviewers.iter().any(|reviewer| {
                reviewer.state == ReviewState::Waiting && reviewer.person.id == *login
            })
        };
        let asked = |login: &String| {
            if keeps_reviews {
                reviewers
                    .iter()
                    .any(|reviewer| reviewer.person.id == *login)
            } else {
                waiting(login)
            }
        };
        ReviewerChange {
            ask: change
                .ask
                .iter()
                .filter(|login| !asked(login))
                .cloned()
                .collect(),
            withdraw: change
                .withdraw
                .iter()
                .filter(|login| waiting(login))
                .cloned()
                .collect(),
        }
    }

    fn review_requester(&self) -> Result<Arc<dyn ErasedReviewRequester>> {
        self.inner
            .review_requester
            .as_ref()
            .map(Arc::clone)
            .ok_or(SyncError::SourceNotConfigured(Source::GitHub))
    }
}
