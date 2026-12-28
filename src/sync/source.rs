use crate::{
    domain::{Context, LinkType, ReviewerChange, ReviewerOptions, Ticket, TicketKey},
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

/// What a source call returns, boxed so the traits below work as trait objects
pub type SourceFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, SourceError>> + Send + 'a>>;

/// External source that can fetch a full snapshot of its contexts
///
/// Implement this trait for each upstream service (Jira, GitHub, Slack) or
/// test fake.
pub trait ContextSource: Send + Sync {
    /// Which [`Source`] this adapter fetches
    fn source(&self) -> Source;

    /// Fetch the current snapshot for this source
    fn fetch(&self) -> SourceFuture<'_, SourceFetch>;
}

/// External target that can transition a Jira ticket to another status
pub trait TicketTransitioner: Send + Sync {
    /// Move `key` to the status named `to_status`
    fn transition_ticket<'a>(
        &'a self,
        key: &'a TicketKey,
        to_status: &'a str,
    ) -> SourceFuture<'a, ()>;
}

/// External target that can relate two Jira tickets
pub trait TicketLinker: Send + Sync {
    /// The issue link types the site has
    fn link_types(&self) -> SourceFuture<'_, Vec<LinkType>>;

    /// Link `from` to `to` with the type named `link_type`, so that `from`
    /// reads in the type's outward wording toward `to`
    fn link_tickets<'a>(
        &'a self,
        from: &'a TicketKey,
        to: &'a TicketKey,
        link_type: &'a str,
    ) -> SourceFuture<'a, ()>;

    /// Make `parent` the parent of `key`
    fn set_parent<'a>(&'a self, key: &'a TicketKey, parent: &'a TicketKey) -> SourceFuture<'a, ()>;
}

/// External source that can read Jira tickets by key, whoever they are
/// assigned to
pub trait TicketFetcher: Send + Sync {
    /// The tickets `keys`, in order. A key Jira does not return comes back as
    /// a placeholder with [`Ticket::unavailable`] set.
    fn fetch_tickets<'a>(&'a self, keys: &'a [TicketKey]) -> SourceFuture<'a, Vec<Ticket>>;
}

/// External target that can post pull requests to the review channel
pub trait ReviewSharer: Send + Sync {
    /// Post `prs` to the review channel in one message. Several pull requests
    /// form a stack, to review in the given order.
    fn share_for_review<'a>(&'a self, prs: &'a [SharePullRequest]) -> SourceFuture<'a, ()>;
}

/// External target that can mark the user's drafts ready for review and ask
/// people to review pull requests
pub trait PullRequestEditor: Send + Sync {
    /// Mark pull request `number` of `repo` ready for review, or leave it when
    /// it is no longer a draft
    fn mark_ready<'a>(&'a self, repo: &'a str, number: u64) -> SourceFuture<'a, ()>;

    /// Who can review pull requests of `repo`
    fn reviewer_options<'a>(&'a self, repo: &'a str) -> SourceFuture<'a, ReviewerOptions>;

    /// Apply `change` to pull request `number` of `repo`
    fn change_reviewers<'a>(
        &'a self,
        repo: &'a str,
        number: u64,
        change: &'a ReviewerChange,
    ) -> SourceFuture<'a, ()>;
}
