//! Pull requests the user authored, was asked to review, or already reviewed

mod error;
mod graphql;
mod markdown;
mod model;
#[cfg(test)]
mod tests;

pub use crate::sources::github::error::GitHubError;
use crate::{
    domain::{PrRole, PullRequest, Staging},
    sources::github::{
        graphql::{GraphQlClient, SearchData, SearchVariables, ThreadData, ThreadVariables},
        model::{Page, PullRequestNode, ReviewThread, State, WorkflowRuns},
    },
};
use dioxus::logger::tracing::debug;
use jiff::{SignedDuration, Timestamp, tz::TimeZone};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};

/// Reusable client for one GitHub account and organization
pub struct GitHubClient {
    graphql: GraphQlClient,
    organization: String,
    login: String,
    ticket_projects: Vec<String>,
    staging_workflow: Option<String>,
}

/// An authored, merged PR into its repository's default branch
struct StagingCandidate {
    /// Position in the fetched pull requests
    index: usize,
    default_branch: String,
}

impl GitHubClient {
    /// Builds a client for an API base such as `https://api.github.com`.
    /// The client appends `/graphql` and sends `token` as a bearer token.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid configuration or HTTP client setup.
    pub fn new(
        token: &str,
        api_base: &str,
        organization: &str,
        login: &str,
        ticket_projects: &[&str],
    ) -> Result<Self, GitHubError> {
        Self::from_owned_config(
            token,
            api_base,
            organization.to_owned(),
            login.to_owned(),
            ticket_projects.iter().copied().map(str::to_owned).collect(),
        )
    }

    pub(crate) fn from_owned_config(
        token: &str,
        api_base: &str,
        organization: String,
        login: String,
        ticket_projects: Vec<String>,
    ) -> Result<Self, GitHubError> {
        validate_search_identities(&organization, &login)?;

        Ok(Self {
            graphql: GraphQlClient::new(token, api_base)?,
            organization,
            login,
            ticket_projects,
            staging_workflow: None,
        })
    }

    pub(crate) fn from_owned_config_with_http_client(
        http: Client,
        token: &str,
        api_base: &str,
        organization: String,
        login: String,
        ticket_projects: Vec<String>,
    ) -> Result<Self, GitHubError> {
        validate_search_identities(&organization, &login)?;

        Ok(Self {
            graphql: GraphQlClient::with_http_client(http, token, api_base)?,
            organization,
            login,
            ticket_projects,
            staging_workflow: None,
        })
    }

    /// The login the token signs in as, through one read-only REST request
    ///
    /// # Errors
    ///
    /// Returns an error when GitHub refuses the token or cannot be reached.
    pub async fn signed_in_as(&self) -> Result<String, GitHubError> {
        #[derive(Deserialize)]
        struct Viewer {
            login: String,
        }
        let viewer: Viewer = self.graphql.get(["user"], &[]).await?;
        Ok(viewer.login)
    }

    /// Tracks merged PRs into the default branch through successful push
    /// runs of `workflow`, a workflow file name such as `main.yml`.
    /// `None` leaves every PR [`Staging::Untracked`].
    #[must_use]
    pub fn with_staging_workflow(mut self, workflow: Option<String>) -> Self {
        self.staging_workflow = workflow;
        self
    }

    /// Fetches the user's open and review-related PRs, and their PRs merged
    /// in the preceding `merged_within_days` 24-hour periods.
    /// GitHub includes team requests in its `review-requested` search.
    ///
    /// # Errors
    ///
    /// Returns an error when the lookback is out of range or GitHub cannot
    /// provide all the requested pages.
    pub async fn fetch_pull_requests(
        &self,
        merged_within_days: u32,
    ) -> Result<Vec<PullRequest>, GitHubError> {
        let hours = i64::from(merged_within_days).saturating_mul(24);
        let cutoff = Timestamp::now()
            .checked_sub(SignedDuration::from_hours(hours))
            .map_err(GitHubError::InvalidLookback)?;
        self.fetch_since(cutoff).await
    }

    async fn fetch_since(&self, cutoff: Timestamp) -> Result<Vec<PullRequest>, GitHubError> {
        let ticket_projects = self
            .ticket_projects
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        let mut seen = HashSet::new();
        let mut pull_requests = Vec::new();
        let mut candidates = Vec::new();
        // A PR can match both reviewer searches after a re-request
        for search in [
            Search::Authored,
            Search::Requested,
            Search::Reviewed,
            Search::Merged { cutoff },
        ] {
            self.fetch_search(
                search,
                &ticket_projects,
                &mut seen,
                &mut pull_requests,
                &mut candidates,
            )
            .await?;
        }
        if let Some(workflow) = &self.staging_workflow {
            self.resolve_staging(workflow, candidates, &mut pull_requests)
                .await?;
        }
        Ok(pull_requests)
    }

    /// Sets [`Staging`] on each candidate with one runs request per repository
    async fn resolve_staging(
        &self,
        workflow: &str,
        candidates: Vec<StagingCandidate>,
        pull_requests: &mut [PullRequest],
    ) -> Result<(), GitHubError> {
        let mut by_repo: BTreeMap<&str, (String, Vec<usize>)> = BTreeMap::new();
        for candidate in candidates {
            let Some(pr) = pull_requests.get(candidate.index) else {
                continue;
            };
            by_repo
                .entry(pr.repo.as_str())
                .or_insert_with(|| (candidate.default_branch, Vec::new()))
                .1
                .push(candidate.index);
        }
        let mut resolved = Vec::new();
        for (repo, (branch, indices)) in by_repo {
            let Some(runs) = self.staging_runs(repo, &branch, workflow).await? else {
                continue;
            };
            let latest_run = runs.latest_created_at();
            resolved.extend(indices.into_iter().map(|index| (index, latest_run)));
        }
        for (index, latest_run) in resolved {
            let Some(pr) = pull_requests.get_mut(index) else {
                continue;
            };
            let deployed = latest_run
                .zip(pr.merged_at)
                .is_some_and(|(run, merged)| run >= merged);
            pr.staging = if deployed {
                Staging::Deployed
            } else {
                Staging::Pending
            };
        }
        Ok(())
    }

    /// Fetches the latest successful push run of `workflow` on `branch`.
    /// Returns `None` when the repository has no such workflow or the token
    /// cannot read its runs, since that must not fail the sync.
    async fn staging_runs(
        &self,
        repo: &str,
        branch: &str,
        workflow: &str,
    ) -> Result<Option<WorkflowRuns>, GitHubError> {
        let Some((owner, name)) = repo.split_once('/') else {
            return Ok(None);
        };
        let segments = [
            "repos",
            owner,
            name,
            "actions",
            "workflows",
            workflow,
            "runs",
        ];
        let query = [
            ("branch", branch),
            ("event", "push"),
            ("status", "success"),
            ("per_page", "1"),
        ];
        match self.graphql.get(segments, &query).await {
            Ok(runs) => Ok(Some(runs)),
            Err(GitHubError::Http(status @ (StatusCode::NOT_FOUND | StatusCode::FORBIDDEN))) => {
                // Every poll asks again, so this stays out of the default log
                debug!(
                    status = status.as_u16(),
                    "Not tracking staging for a repository"
                );
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    async fn fetch_search(
        &self,
        search: Search,
        ticket_projects: &[&str],
        seen: &mut HashSet<String>,
        pull_requests: &mut Vec<PullRequest>,
        candidates: &mut Vec<StagingCandidate>,
    ) -> Result<(), GitHubError> {
        let query = search.query(&self.organization, &self.login);
        let mut cursor = None;
        loop {
            let data: SearchData = self
                .graphql
                .post(
                    "SearchPullRequests",
                    SearchVariables {
                        query: &query,
                        cursor: cursor.as_deref(),
                        login: &self.login,
                        include_threads: matches!(search, Search::Authored | Search::Merged { .. }),
                    },
                )
                .await?;
            if data.search.issue_count > 1000 {
                return Err(GitHubError::SearchLimit {
                    count: data.search.issue_count,
                });
            }
            for mut node in data.search.page.nodes.into_iter().flatten().flatten() {
                let Some(role) = search.role_for(&node, &self.login) else {
                    continue;
                };
                if !seen.insert(node.id.clone()) {
                    continue;
                }
                let threads = if role == PrRole::Author {
                    let page = node
                        .review_threads
                        .take()
                        .ok_or(GitHubError::MissingData("reviewThreads"))?;
                    self.fetch_review_threads(&node.id, page).await?
                } else {
                    Vec::new()
                };
                if role == PrRole::Author
                    && node.state == State::Merged
                    && let Some(branch) = node.default_branch_base()
                {
                    candidates.push(StagingCandidate {
                        index: pull_requests.len(),
                        default_branch: branch.to_owned(),
                    });
                }
                pull_requests.push(node.into_pull_request(
                    role,
                    &self.login,
                    ticket_projects,
                    threads,
                ));
            }
            cursor = data.search.page.page_info.next_cursor(cursor.as_deref())?;
            if cursor.is_none() {
                return Ok(());
            }
        }
    }

    async fn fetch_review_threads(
        &self,
        id: &str,
        mut page: Page<ReviewThread>,
    ) -> Result<Vec<ReviewThread>, GitHubError> {
        let mut threads = Vec::new();
        let mut cursor = None;
        loop {
            threads.extend(page.nodes.into_iter().flatten().flatten());
            let Some(next) = page.page_info.next_cursor(cursor.as_deref())? else {
                return Ok(threads);
            };
            let data: ThreadData = self
                .graphql
                .post("MoreReviewThreads", ThreadVariables { id, cursor: &next })
                .await?;
            page = data
                .node
                .ok_or(GitHubError::MissingData("pull request node"))?
                .review_threads;
            cursor = Some(next);
        }
    }
}

fn validate_search_identities(organization: &str, login: &str) -> Result<(), GitHubError> {
    if ![organization, login].into_iter().all(|identifier| {
        !identifier.is_empty()
            && identifier
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    }) {
        return Err(GitHubError::InvalidSearchIdentity);
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Search {
    Authored,
    Requested,
    Reviewed,
    Merged { cutoff: Timestamp },
}

impl Search {
    fn query(self, organization: &str, login: &str) -> String {
        let qualifiers = match self {
            Self::Authored => format!("is:open author:{login}"),
            Self::Requested => format!("is:open review-requested:{login}"),
            Self::Reviewed => format!("is:open reviewed-by:{login}"),
            Self::Merged { cutoff } => {
                let date = cutoff.to_zoned_datetime(TimeZone::UTC).date();
                format!("is:merged author:{login} merged:>={date}")
            }
        };
        format!("org:{organization} is:pr {qualifiers}")
    }

    fn role_for(self, node: &PullRequestNode, login: &str) -> Option<PrRole> {
        let authored = node.author.as_ref().is_some_and(|actor| actor.is(login));
        match self {
            Self::Authored if authored && node.state == State::Open => Some(PrRole::Author),
            Self::Merged { cutoff }
                if authored
                    && node.state == State::Merged
                    && node.merged_at.is_some_and(|at| at >= cutoff) =>
            {
                Some(PrRole::Author)
            }
            Self::Requested | Self::Reviewed if !authored && node.state == State::Open => {
                Some(PrRole::Reviewer {
                    requested: matches!(self, Self::Requested),
                })
            }
            _ => None,
        }
    }
}
