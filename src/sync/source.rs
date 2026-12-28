use crate::{
    domain::{Context, LinkType, ReviewerChange, ReviewerOptions, ThreadId, Ticket, TicketKey},
    store::Source,
    sync::error::SourceError,
};
use std::{future::Future, pin::Pin};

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
        ThreadId::for_shared_pull_request(&self.repo, self.number)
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
    fn fetch(&self) -> impl Future<Output = Result<SourceFetch, SourceError>> + Send;
}

/// External target that can transition a Jira ticket to another status
pub trait TicketTransitioner: Send + Sync {
    /// Move `key` to the status named `to_status`
    fn transition_ticket(
        &self,
        key: &TicketKey,
        to_status: &str,
    ) -> impl Future<Output = Result<(), SourceError>> + Send;
}

/// External target that can relate two Jira tickets
pub trait TicketLinker: Send + Sync {
    /// The issue link types the site has
    fn link_types(&self) -> impl Future<Output = Result<Vec<LinkType>, SourceError>> + Send;

    /// Link `from` to `to` with the type named `link_type`, so that `from`
    /// reads in the type's outward wording toward `to`
    fn link_tickets(
        &self,
        from: &TicketKey,
        to: &TicketKey,
        link_type: &str,
    ) -> impl Future<Output = Result<(), SourceError>> + Send;

    /// Make `parent` the parent of `key`
    fn set_parent(
        &self,
        key: &TicketKey,
        parent: &TicketKey,
    ) -> impl Future<Output = Result<(), SourceError>> + Send;
}

/// External source that can read Jira tickets by key, whoever they are
/// assigned to
pub trait TicketFetcher: Send + Sync {
    /// The tickets `keys`, in order. A key Jira does not return comes back as
    /// a placeholder with [`Ticket::unavailable`] set.
    fn fetch_tickets(
        &self,
        keys: &[TicketKey],
    ) -> impl Future<Output = Result<Vec<Ticket>, SourceError>> + Send;
}

/// External target that can post pull requests to the review channel
pub trait ReviewSharer: Send + Sync {
    /// Post `prs` to the review channel in one message. Several pull requests
    /// form a stack, to review in the given order.
    fn share_for_review(
        &self,
        prs: &[SharePullRequest],
    ) -> impl Future<Output = Result<(), SourceError>> + Send;
}

/// External target that can mark the user's draft pull requests ready for
/// review
pub trait DraftFinisher: Send + Sync {
    /// Mark pull request `number` of `repo` ready for review, or leave it when
    /// it is no longer a draft
    fn mark_ready(
        &self,
        repo: &str,
        number: u64,
    ) -> impl Future<Output = Result<(), SourceError>> + Send;
}

/// External target that can ask people to review the user's pull requests
pub trait ReviewRequester: Send + Sync {
    /// Who can review pull requests of `repo`
    fn reviewer_options(
        &self,
        repo: &str,
    ) -> impl Future<Output = Result<ReviewerOptions, SourceError>> + Send;

    /// Apply `change` to pull request `number` of `repo`
    fn change_reviewers(
        &self,
        repo: &str,
        number: u64,
        change: &ReviewerChange,
    ) -> impl Future<Output = Result<(), SourceError>> + Send;
}

pub(super) type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub(super) trait ErasedContextSource: Send + Sync {
    fn source(&self) -> Source;
    fn fetch(&self) -> BoxFuture<'_, Result<SourceFetch, SourceError>>;
}

impl<T: ContextSource> ErasedContextSource for T {
    fn source(&self) -> Source {
        Self::source(self)
    }

    fn fetch(&self) -> BoxFuture<'_, Result<SourceFetch, SourceError>> {
        Box::pin(Self::fetch(self))
    }
}

pub(super) trait ErasedTicketTransitioner: Send + Sync {
    fn transition_ticket<'a>(
        &'a self,
        key: &'a TicketKey,
        to_status: &'a str,
    ) -> BoxFuture<'a, Result<(), SourceError>>;
}

impl<T: TicketTransitioner> ErasedTicketTransitioner for T {
    fn transition_ticket<'a>(
        &'a self,
        key: &'a TicketKey,
        to_status: &'a str,
    ) -> BoxFuture<'a, Result<(), SourceError>> {
        Box::pin(Self::transition_ticket(self, key, to_status))
    }
}

pub(super) trait ErasedTicketFetcher: Send + Sync {
    fn fetch_tickets<'a>(
        &'a self,
        keys: &'a [TicketKey],
    ) -> BoxFuture<'a, Result<Vec<Ticket>, SourceError>>;
}

impl<T: TicketFetcher> ErasedTicketFetcher for T {
    fn fetch_tickets<'a>(
        &'a self,
        keys: &'a [TicketKey],
    ) -> BoxFuture<'a, Result<Vec<Ticket>, SourceError>> {
        Box::pin(Self::fetch_tickets(self, keys))
    }
}

pub(super) trait ErasedTicketLinker: Send + Sync {
    fn link_types(&self) -> BoxFuture<'_, Result<Vec<LinkType>, SourceError>>;
    fn link_tickets<'a>(
        &'a self,
        from: &'a TicketKey,
        to: &'a TicketKey,
        link_type: &'a str,
    ) -> BoxFuture<'a, Result<(), SourceError>>;
    fn set_parent<'a>(
        &'a self,
        key: &'a TicketKey,
        parent: &'a TicketKey,
    ) -> BoxFuture<'a, Result<(), SourceError>>;
}

impl<T: TicketLinker> ErasedTicketLinker for T {
    fn link_types(&self) -> BoxFuture<'_, Result<Vec<LinkType>, SourceError>> {
        Box::pin(Self::link_types(self))
    }

    fn link_tickets<'a>(
        &'a self,
        from: &'a TicketKey,
        to: &'a TicketKey,
        link_type: &'a str,
    ) -> BoxFuture<'a, Result<(), SourceError>> {
        Box::pin(Self::link_tickets(self, from, to, link_type))
    }

    fn set_parent<'a>(
        &'a self,
        key: &'a TicketKey,
        parent: &'a TicketKey,
    ) -> BoxFuture<'a, Result<(), SourceError>> {
        Box::pin(Self::set_parent(self, key, parent))
    }
}

pub(super) trait ErasedReviewSharer: Send + Sync {
    fn share_for_review<'a>(
        &'a self,
        prs: &'a [SharePullRequest],
    ) -> BoxFuture<'a, Result<(), SourceError>>;
}

impl<T: ReviewSharer> ErasedReviewSharer for T {
    fn share_for_review<'a>(
        &'a self,
        prs: &'a [SharePullRequest],
    ) -> BoxFuture<'a, Result<(), SourceError>> {
        Box::pin(Self::share_for_review(self, prs))
    }
}

pub(super) trait ErasedDraftFinisher: Send + Sync {
    fn mark_ready<'a>(
        &'a self,
        repo: &'a str,
        number: u64,
    ) -> BoxFuture<'a, Result<(), SourceError>>;
}

impl<T: DraftFinisher> ErasedDraftFinisher for T {
    fn mark_ready<'a>(
        &'a self,
        repo: &'a str,
        number: u64,
    ) -> BoxFuture<'a, Result<(), SourceError>> {
        Box::pin(Self::mark_ready(self, repo, number))
    }
}

pub(super) trait ErasedReviewRequester: Send + Sync {
    fn reviewer_options<'a>(
        &'a self,
        repo: &'a str,
    ) -> BoxFuture<'a, Result<ReviewerOptions, SourceError>>;
    fn change_reviewers<'a>(
        &'a self,
        repo: &'a str,
        number: u64,
        change: &'a ReviewerChange,
    ) -> BoxFuture<'a, Result<(), SourceError>>;
}

impl<T: ReviewRequester> ErasedReviewRequester for T {
    fn reviewer_options<'a>(
        &'a self,
        repo: &'a str,
    ) -> BoxFuture<'a, Result<ReviewerOptions, SourceError>> {
        Box::pin(Self::reviewer_options(self, repo))
    }

    fn change_reviewers<'a>(
        &'a self,
        repo: &'a str,
        number: u64,
        change: &'a ReviewerChange,
    ) -> BoxFuture<'a, Result<(), SourceError>> {
        Box::pin(Self::change_reviewers(self, repo, number, change))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_none, assert_some_eq};
    use rstest::rstest;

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
    #[case::non_numeric("pr:acme/api#abc")]
    #[case::no_hash("pr:acme/api")]
    fn rejects_non_pr_thread_ids(#[case] raw: &str) {
        let id = ThreadId::from_stored(raw.to_owned());
        assert_none!(PullRequestRef::from_thread_id(&id));
    }
}
