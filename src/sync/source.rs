use std::future::Future;
use std::pin::Pin;

use crate::domain::{Context, ThreadId, TicketKey};
use crate::store::Source;
use crate::sync::error::SourceError;

/// Reference to a pull request by repository (`owner/name`) and number
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PullRequestRef {
    pub repo: String,
    pub number: u64,
}

impl PullRequestRef {
    /// Construct a pull request reference
    #[must_use]
    pub fn new(repo: impl Into<String>, number: u64) -> Self {
        Self {
            repo: repo.into(),
            number,
        }
    }

    /// Parse a [`ThreadId`] produced by [`ThreadId::for_pull_request`]
    #[must_use]
    pub fn from_thread_id(id: &ThreadId) -> Option<Self> {
        let rest = id.as_str().strip_prefix("pr:")?;
        let (repo, number) = rest.rsplit_once('#')?;
        if repo.is_empty() {
            return None;
        }
        let number = number.parse::<u64>().ok()?;
        Some(Self {
            repo: repo.to_owned(),
            number,
        })
    }

    /// Convert to the [`ThreadId`] key expected by [`crate::engine::Input::shared_for_review`]
    #[must_use]
    pub fn to_thread_id(&self) -> ThreadId {
        ThreadId::for_pull_request(&self.repo, self.number)
    }
}

/// Snapshot returned by a single [`ContextSource::fetch`] call
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SourceFetch {
    /// Contexts belonging to the fetched source
    pub contexts: Vec<Context>,
    /// Pull requests observed as already shared in the review channel
    pub shared_prs: Vec<PullRequestRef>,
}

impl SourceFetch {
    /// Create a fetch result with contexts and no reported shared pull requests
    #[must_use]
    pub const fn contexts(contexts: Vec<Context>) -> Self {
        Self {
            contexts,
            shared_prs: Vec::new(),
        }
    }

    /// Create a fetch result with contexts and already-shared pull requests
    #[must_use]
    pub const fn with_shared_prs(contexts: Vec<Context>, shared_prs: Vec<PullRequestRef>) -> Self {
        Self {
            contexts,
            shared_prs,
        }
    }
}

/// Pull request details supplied to [`ReviewSharer::share_for_review`]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharePullRequest {
    pub repo: String,
    pub number: u64,
    /// Pull request title from the cached snapshot, when available
    pub title: Option<String>,
    /// Pull request web URL from the cached snapshot, when available
    pub url: Option<String>,
}

/// External source that can fetch a full snapshot of its contexts
///
/// Implement this trait for each upstream service (Jira, GitHub, Slack) or
/// test fake. Because the trait method returns `impl Future + Send`, concrete
/// implementations can use regular `async fn` syntax without proc macros.
pub trait ContextSource: Send + Sync {
    /// Which [`Source`] this adapter fetches
    fn source(&self) -> Source;

    /// Fetch the current snapshot for this source
    fn fetch(&self) -> impl Future<Output = std::result::Result<SourceFetch, SourceError>> + Send;
}

/// External target that can transition a Jira ticket to another status
pub trait TicketTransitioner: Send + Sync {
    /// Move `key` to the status named `to_status`
    fn transition_ticket(
        &self,
        key: &TicketKey,
        to_status: &str,
    ) -> impl Future<Output = std::result::Result<(), SourceError>> + Send;
}

/// External target that can post a pull request to the review channel
pub trait ReviewSharer: Send + Sync {
    /// Post `pr` to the review channel
    fn share_for_review(
        &self,
        pr: &SharePullRequest,
    ) -> impl Future<Output = std::result::Result<(), SourceError>> + Send;
}

pub(super) type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub(super) trait ErasedContextSource: Send + Sync {
    fn source(&self) -> Source;
    fn fetch(&self) -> BoxFuture<'_, std::result::Result<SourceFetch, SourceError>>;
}

impl<T: ContextSource> ErasedContextSource for T {
    fn source(&self) -> Source {
        Self::source(self)
    }

    fn fetch(&self) -> BoxFuture<'_, std::result::Result<SourceFetch, SourceError>> {
        Box::pin(Self::fetch(self))
    }
}

pub(super) trait ErasedTicketTransitioner: Send + Sync {
    fn transition_ticket<'a>(
        &'a self,
        key: &'a TicketKey,
        to_status: &'a str,
    ) -> BoxFuture<'a, std::result::Result<(), SourceError>>;
}

impl<T: TicketTransitioner> ErasedTicketTransitioner for T {
    fn transition_ticket<'a>(
        &'a self,
        key: &'a TicketKey,
        to_status: &'a str,
    ) -> BoxFuture<'a, std::result::Result<(), SourceError>> {
        Box::pin(Self::transition_ticket(self, key, to_status))
    }
}

pub(super) trait ErasedReviewSharer: Send + Sync {
    fn share_for_review<'a>(
        &'a self,
        pr: &'a SharePullRequest,
    ) -> BoxFuture<'a, std::result::Result<(), SourceError>>;
}

impl<T: ReviewSharer> ErasedReviewSharer for T {
    fn share_for_review<'a>(
        &'a self,
        pr: &'a SharePullRequest,
    ) -> BoxFuture<'a, std::result::Result<(), SourceError>> {
        Box::pin(Self::share_for_review(self, pr))
    }
}

#[cfg(test)]
mod tests {
    use claims::{assert_none, assert_some_eq};
    use rstest::rstest;

    use super::*;

    #[test]
    fn round_trips_pull_request_ref_with_thread_id() {
        let pr_ref = PullRequestRef::new("acme/backend", 42);
        let thread_id = pr_ref.to_thread_id();
        assert_eq!(thread_id, ThreadId::for_pull_request("acme/backend", 42));
        assert_some_eq!(PullRequestRef::from_thread_id(&thread_id), pr_ref);
    }

    #[rstest]
    #[case::ticket("ticket:OPS-1")]
    #[case::missing_repo("pr:#42")]
    #[case::missing_number("pr:acme/api#")]
    #[case::non_numeric("pr:acme/api#abc")]
    #[case::no_hash("pr:acme/api")]
    fn rejects_non_pr_thread_ids(#[case] raw: &str) {
        let id = ThreadId::from_stored(raw.to_owned());
        assert_none!(PullRequestRef::from_thread_id(&id));
    }
}
