use crate::domain::{Message, Person, Reviewer, TicketKey};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::ops::Not;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PrState {
    Draft,
    Open,
    Merged,
    Closed,
}

/// Combined state of a pull request's status checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Checks {
    None,
    Pending,
    Passing,
    Failing,
}

/// The latest review decision on a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReviewDecision {
    Pending,
    ChangesRequested,
    Approved,
}

/// Whether a merged pull request's code has reached staging.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Staging {
    /// Not tracked: the PR is open or closed, someone else wrote it, it does
    /// not target the default branch, or no staging workflow applies.
    #[default]
    Untracked,
    /// Merged, but no successful staging run has started since the merge.
    Pending,
    /// A successful staging run started at or after the merge.
    Deployed,
}

impl Staging {
    #[allow(clippy::trivially_copy_pass_by_ref)]
    const fn is_untracked(&self) -> bool {
        matches!(self, Self::Untracked)
    }
}

/// How the user relates to a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PrRole {
    Author,
    /// `requested` is false once the user has reviewed and no new review was
    /// requested since.
    Reviewer {
        requested: bool,
    },
}

/// A pull request the user wrote or was asked to review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    /// `owner/name`, such as `acme/api`.
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    /// The description in Slack mrkdwn, so it renders like messages. Empty
    /// when the pull request has none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub author: Person,
    pub role: PrRole,
    pub state: PrState,
    pub checks: Checks,
    pub review: ReviewDecision,
    /// Review comments and threads that still wait on the user's reply.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unanswered: Vec<Message>,
    /// Who was asked to review the user's own pull request or reviewed it.
    /// Empty for others' pull requests; teams are left out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reviewers: Vec<Reviewer>,
    /// When someone else last submitted a review of the user's own pull
    /// request, with or without comments. `None` for others' pull requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<Timestamp>,
    /// The user approved this pull request of someone else's, and the approval
    /// was not dismissed.
    #[serde(default, skip_serializing_if = "Not::not")]
    pub approved_by_me: bool,
    /// When the user last submitted a review of someone else's pull request,
    /// with or without comments. `None` for the user's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub my_reviewed_at: Option<Timestamp>,
    /// The ticket named in the branch or title, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<TicketKey>,
    pub updated_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged_at: Option<Timestamp>,
    /// The branch the pull request merges from. Empty in snapshots saved
    /// before branch names were kept.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub head_branch: String,
    /// The branch the pull request merges into. Empty in snapshots saved
    /// before branch names were kept.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_branch: String,
    #[serde(default, skip_serializing_if = "Staging::is_untracked")]
    pub staging: Staging,
}

impl PullRequest {
    /// Whether the user still has to review this open or draft pull request:
    /// they have not approved it, or were asked to review it again since.
    #[must_use]
    pub const fn awaits_my_review(&self) -> bool {
        matches!(self.state, PrState::Open | PrState::Draft)
            && match self.role {
                PrRole::Author => false,
                PrRole::Reviewer { requested } => requested || !self.approved_by_me,
            }
    }
}

/// Reads the repository and number from a GitHub pull request URL, including
/// links to subpages, queries, or fragments.
pub fn pull_request_url(url: &str) -> Option<(&str, u64)> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    let path = rest.strip_prefix("github.com/")?.split(['?', '#']).next()?;
    let (repo_end, _) = path.match_indices('/').nth(1)?;
    let (repo, rest) = path.split_at_checked(repo_end)?;
    let (owner, name) = repo.split_once('/')?;
    let number = rest.strip_prefix("/pull/")?.split('/').next()?;
    if owner.is_empty() || name.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((repo, number.parse().ok()?))
}
