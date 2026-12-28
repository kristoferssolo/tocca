//! Pull requests the user authored, was asked to review, or already reviewed

mod error;
mod graphql;
mod markdown;
mod model;
mod ready;
mod reviewers;

pub use crate::sources::github::error::GitHubError;
use crate::{
    domain::{PrRole, PullRequest, Staging},
    sources::github::{
        graphql::{GraphQlClient, SearchData, SearchVariables, ThreadData, ThreadVariables},
        model::{Page, PullRequestNode, ReviewThread, State, WorkflowRuns},
    },
};
use dioxus::logger::tracing::debug;
use jiff::{SignedDuration, Timestamp, civil::Date, tz::TimeZone};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use tokio::{join, try_join};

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

struct FetchedPullRequest {
    id: String,
    staging_branch: Option<String>,
    pull_request: PullRequest,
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

    /// Fetches the user's open and review-related PRs, and the PRs they wrote
    /// or reviewed that merged in the preceding `merged_within_days` 24-hour
    /// periods.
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
        let (authored, requested, reviewed, merged, reviewed_merged) = join!(
            self.fetch_search(Search::Authored, &ticket_projects),
            self.fetch_search(Search::Requested, &ticket_projects),
            self.fetch_search(Search::Reviewed, &ticket_projects),
            self.fetch_search(Search::Merged { cutoff }, &ticket_projects),
            self.fetch_search(Search::ReviewedMerged { cutoff }, &ticket_projects),
        );
        let batches = [authored?, requested?, reviewed?, merged?, reviewed_merged?];
        let total = batches.iter().map(Vec::len).sum::<usize>();
        let mut seen = HashSet::with_capacity(total);
        let mut pull_requests = Vec::with_capacity(total);
        let mut candidates = Vec::new();
        // A PR can match both reviewer searches after a re-request; keep
        // Requested ahead of Reviewed so requested=true wins.
        for batch in batches {
            for fetched in batch {
                if !seen.insert(fetched.id) {
                    continue;
                }
                if let Some(default_branch) = fetched.staging_branch {
                    candidates.push(StagingCandidate {
                        index: pull_requests.len(),
                        default_branch,
                    });
                }
                pull_requests.push(fetched.pull_request);
            }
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
        let repos = by_repo.into_iter().collect::<Vec<_>>();
        let mut resolved = Vec::new();
        let (chunks, remainder) = repos.as_chunks::<4>();
        for [a, b, c, d] in chunks {
            let (ra, rb, rc, rd) = try_join!(
                self.staging_runs(a.0, &(a.1).0, workflow),
                self.staging_runs(b.0, &(b.1).0, workflow),
                self.staging_runs(c.0, &(c.1).0, workflow),
                self.staging_runs(d.0, &(d.1).0, workflow),
            )?;
            for (entry, runs) in [(a, ra), (b, rb), (c, rc), (d, rd)] {
                if let Some(runs) = runs {
                    let latest_run = runs.latest_created_at();
                    resolved.extend((entry.1).1.iter().map(|&index| (index, latest_run)));
                }
            }
        }
        for (repo, (branch, indices)) in remainder {
            if let Some(runs) = self.staging_runs(repo, branch, workflow).await? {
                let latest_run = runs.latest_created_at();
                resolved.extend(indices.iter().map(|&index| (index, latest_run)));
            }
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
    ) -> Result<Vec<FetchedPullRequest>, GitHubError> {
        let query = search.query(&self.organization, &self.login);
        let mut seen = HashSet::new();
        let mut fetched = Vec::new();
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
                let staging_branch = (role == PrRole::Author && node.state == State::Merged)
                    .then(|| node.default_branch_base().map(str::to_owned))
                    .flatten();
                let id = node.id.clone();
                fetched.push(FetchedPullRequest {
                    id,
                    staging_branch,
                    pull_request: node.into_pull_request(
                        role,
                        &self.login,
                        ticket_projects,
                        threads,
                    ),
                });
            }
            cursor = data.search.page.page_info.next_cursor(cursor.as_deref())?;
            if cursor.is_none() {
                return Ok(fetched);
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

fn utc_date(at: Timestamp) -> Date {
    at.to_zoned_datetime(TimeZone::UTC).date()
}

#[derive(Clone, Copy)]
enum Search {
    Authored,
    Requested,
    Reviewed,
    Merged {
        cutoff: Timestamp,
    },
    /// Others' PRs the user reviewed, once merged
    ReviewedMerged {
        cutoff: Timestamp,
    },
}

impl Search {
    fn query(self, organization: &str, login: &str) -> String {
        let qualifiers = match self {
            Self::Authored => format!("is:open author:{login}"),
            Self::Requested => format!("is:open review-requested:{login}"),
            Self::Reviewed => format!("is:open reviewed-by:{login}"),
            Self::Merged { cutoff } => {
                format!("is:merged author:{login} merged:>={}", utc_date(cutoff))
            }
            Self::ReviewedMerged { cutoff } => format!(
                "is:merged reviewed-by:{login} -author:{login} merged:>={}",
                utc_date(cutoff)
            ),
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
            Self::ReviewedMerged { cutoff }
                if !authored
                    && node.state == State::Merged
                    && node.merged_at.is_some_and(|at| at >= cutoff) =>
            {
                Some(PrRole::Reviewer { requested: false })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        Checks, Message, Person, PrState, ReviewDecision, ReviewState, Staging, TicketKey,
    };
    use claims::{assert_err, assert_ok, assert_some, assert_some_eq};
    use rstest::{fixture, rstest};
    use serde_json::{Value, json};
    use std::assert_matches;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_json, body_partial_json, header, method, path, query_param},
    };

    const AUTHORED: &str = include_str!("../../../tests/fixtures/github/authored.json");
    const AUTHORED_NEXT: &str = include_str!("../../../tests/fixtures/github/authored-next.json");
    const REQUESTED: &str = include_str!("../../../tests/fixtures/github/requested.json");
    const REVIEWED: &str = include_str!("../../../tests/fixtures/github/reviewed.json");
    const MERGED: &str = include_str!("../../../tests/fixtures/github/merged.json");
    const REVIEWED_MERGED: &str =
        include_str!("../../../tests/fixtures/github/reviewed-merged.json");
    const MORE_THREADS: &str = include_str!("../../../tests/fixtures/github/more-threads.json");
    const AUTHORED_QUERY: &str = "org:paper-grove is:pr is:open author:fern-owl";

    #[fixture]
    async fn server() -> MockServer {
        MockServer::start().await
    }

    fn client(api_base: &str) -> GitHubClient {
        assert_ok!(GitHubClient::new(
            "fixture-token",
            api_base,
            "paper-grove",
            "fern-owl",
            &["APP"],
        ))
    }

    async fn mount_request(
        server: &MockServer,
        operation: &str,
        variables: Value,
        response: ResponseTemplate,
    ) {
        Mock::given(method("POST"))
            .and(path("/api/graphql"))
            .and(header("Authorization", "Bearer fixture-token"))
            .and(body_json(json!({
                "query": include_str!("pull_requests.graphql"),
                "operationName": operation,
                "variables": variables,
            })))
            .respond_with(response)
            .expect(1)
            .mount(server)
            .await;
    }

    async fn mount_search(
        server: &MockServer,
        query: &str,
        cursor: Option<&str>,
        include_threads: bool,
        response: ResponseTemplate,
    ) {
        mount_request(
            server,
            "SearchPullRequests",
            json!({
                "query": query,
                "cursor": cursor,
                "login": "fern-owl",
                "includeThreads": include_threads,
            }),
            response,
        )
        .await;
    }

    fn fixture_response(fixture: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_raw(fixture, "application/json")
    }

    #[rstest]
    #[tokio::test]
    async fn fetches_all_roles_and_follows_both_cursors(#[future(awt)] server: MockServer) {
        for (query, cursor, include_threads, fixture) in [
            (AUTHORED_QUERY, None, true, AUTHORED),
            (AUTHORED_QUERY, Some("search-page-1"), true, AUTHORED_NEXT),
            (
                "org:paper-grove is:pr is:open review-requested:fern-owl",
                None,
                false,
                REQUESTED,
            ),
            (
                "org:paper-grove is:pr is:open reviewed-by:fern-owl",
                None,
                false,
                REVIEWED,
            ),
            (
                "org:paper-grove is:pr is:merged author:fern-owl merged:>=2026-07-20",
                None,
                true,
                MERGED,
            ),
            (
                "org:paper-grove is:pr is:merged reviewed-by:fern-owl -author:fern-owl merged:>=2026-07-20",
                None,
                false,
                REVIEWED_MERGED,
            ),
        ] {
            mount_search(
                &server,
                query,
                cursor,
                include_threads,
                fixture_response(fixture),
            )
            .await;
        }
        mount_request(
            &server,
            "MoreReviewThreads",
            json!({"id": "PR_relay41", "cursor": "thread-page-1"}),
            fixture_response(MORE_THREADS),
        )
        .await;

        let client = client(&format!("{}/api/", server.uri()));
        let cutoff = assert_ok!("2026-07-20T12:00:00Z".parse());
        let pull_requests = assert_ok!(client.fetch_since(cutoff).await);
        let summaries = pull_requests
            .iter()
            .map(|pr| {
                (
                    pr.repo.as_str(),
                    pr.number,
                    pr.role,
                    pr.state,
                    pr.checks,
                    pr.review,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            summaries,
            [
                (
                    "paper-grove/relay",
                    41,
                    PrRole::Author,
                    PrState::Draft,
                    Checks::Pending,
                    ReviewDecision::Pending
                ),
                (
                    "paper-grove/relay",
                    42,
                    PrRole::Author,
                    PrState::Open,
                    Checks::Failing,
                    ReviewDecision::ChangesRequested
                ),
                (
                    "paper-grove/loom",
                    42,
                    PrRole::Reviewer { requested: true },
                    PrState::Open,
                    Checks::Pending,
                    ReviewDecision::Pending
                ),
                (
                    "paper-grove/loom",
                    43,
                    PrRole::Reviewer { requested: false },
                    PrState::Open,
                    Checks::Passing,
                    ReviewDecision::Approved
                ),
                (
                    "paper-grove/relay",
                    39,
                    PrRole::Author,
                    PrState::Merged,
                    Checks::None,
                    ReviewDecision::Approved
                ),
                (
                    "paper-grove/loom",
                    40,
                    PrRole::Reviewer { requested: false },
                    PrState::Merged,
                    Checks::Passing,
                    ReviewDecision::Approved
                ),
            ],
        );
        let approved_by_me = pull_requests
            .iter()
            .filter(|pr| pr.approved_by_me)
            .map(|pr| pr.number)
            .collect::<Vec<_>>();
        assert_eq!(approved_by_me, [43, 40]);
        let my_reviews = pull_requests
            .iter()
            .filter_map(|pr| Some((pr.number, pr.my_reviewed_at?.to_string())))
            .collect::<Vec<_>>();
        assert_eq!(my_reviews, [(40, "2026-07-22T09:30:00Z".to_owned())]);
        let unanswered = pull_requests[0]
            .unanswered
            .iter()
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            unanswered,
            [
                "Can we retry after a timeout?",
                "Please keep the original error."
            ]
        );
        assert_eq!(
            pull_requests[0].description,
            "*Why*\n\nRetries *failed* deliveries"
        );
        assert_eq!(pull_requests[0].author.name, "Fern Owl");
        assert_eq!(pull_requests[0].head_branch, "feature/app-214-delivery");
        assert_eq!(pull_requests[0].base_branch, "main");
        assert_some_eq!(
            pull_requests[0].ticket.as_ref().map(TicketKey::as_str),
            "APP-214"
        );
        assert_eq!(
            pull_requests[0].reviewed_at,
            Some(assert_ok!("2026-07-26T11:00:00Z".parse())),
            "the latest review by someone else, not the user's own or a pending one"
        );
        let reviewers = pull_requests[0]
            .reviewers
            .iter()
            .map(|reviewer| (reviewer.person.name.as_str(), reviewer.state))
            .collect::<Vec<_>>();
        assert_eq!(
            reviewers,
            [
                ("moss-tern", ReviewState::Waiting),
                ("Reed Heron", ReviewState::Approved),
                ("Dune Lark", ReviewState::Approved),
            ],
            "someone asked again waits; the user, a bot, and a team are left out"
        );
        assert_eq!(
            pull_requests[0].unanswered[0],
            Message {
                author: Person {
                    id: "moss-tern".to_owned(),
                    name: "moss-tern".to_owned(),
                },
                from_me: false,
                text: "Can we retry after a timeout?".to_owned(),
                at: assert_ok!("2026-07-26T10:30:00Z".parse()),
                url: Some(
                    "https://github.com/paper-grove/relay/pull/41#discussion_r811".to_owned()
                ),
                mentions_me: false,
            }
        );
        assert_eq!(pull_requests[1].description, "");
        assert_some_eq!(
            pull_requests[1].ticket.as_ref(),
            &assert_some!(TicketKey::parse("APP-215"))
        );
    }

    #[rstest]
    #[case::unauthorized(ResponseTemplate::new(401), |error| assert_matches!(error, GitHubError::Unauthorized))]
    #[case::graphql_partial(
        fixture_response(r#"{"data":{"search":null},"errors":[{"message":"Could not resolve to a Repository","type":"NOT_FOUND","path":["search"]}]}"#),
        |error| assert_matches!(error, GitHubError::GraphQl { messages } if messages == ["Could not resolve to a Repository"])
    )]
    #[case::primary_rate_limit(
        fixture_response(r#"{"data":null,"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded"}]}"#)
            .append_header("x-ratelimit-remaining", "0")
            .append_header("x-ratelimit-reset", "1784548800"),
        |error| assert_matches!(error, GitHubError::RateLimited { retry_after: None, resets_at: Some(at) } if at.as_second() == 1_784_548_800)
    )]
    #[case::secondary_rate_limit(
        ResponseTemplate::new(403).set_body_json(json!({"message":"You have exceeded a secondary rate limit."})),
        |error| assert_matches!(error, GitHubError::RateLimited { retry_after: None, resets_at: None })
    )]
    #[case::retry_after(
        ResponseTemplate::new(429).append_header("retry-after", "60"),
        |error| assert_matches!(error, GitHubError::RateLimited { retry_after: Some(delay), .. } if delay.as_secs() == 60)
    )]
    #[case::invalid_cursor(
        fixture_response(r#"{"data":{"search":{"issueCount":51,"nodes":[],"pageInfo":{"hasNextPage":true,"endCursor":null}}}}"#).append_header("x-ratelimit-remaining", "0"),
        |error| assert_matches!(error, GitHubError::InvalidCursor)
    )]
    #[case::search_limit(
        fixture_response(r#"{"data":{"search":{"issueCount":1001,"nodes":[],"pageInfo":{"hasNextPage":true,"endCursor":"page-1"}}}}"#),
        |error| assert_matches!(error, GitHubError::SearchLimit { count: 1001 })
    )]
    #[tokio::test]
    async fn reports_api_failures(
        #[future(awt)] server: MockServer,
        #[case] response: ResponseTemplate,
        #[case] verify_error: impl FnOnce(GitHubError),
    ) {
        mount_search(&server, AUTHORED_QUERY, None, true, response).await;
        let client = client(&format!("{}/api", server.uri()));
        verify_error(assert_err!(client.fetch_pull_requests(7).await));
    }

    const MERGED_AT: &str = "2026-07-24T12:00:00Z";
    const STAGING_CUTOFF: &str = "2026-07-20T00:00:00Z";

    fn merged_node(repo: &str, number: u64, base: &str) -> Value {
        json!({
            "id": format!("PR_{repo}_{number}"),
            "repository": {
                "nameWithOwner": repo,
                "defaultBranchRef": {"name": "dev"},
            },
            "number": number,
            "title": "Record delivery",
            "url": format!("https://github.com/{repo}/pull/{number}"),
            "author": {"login": "fern-owl", "name": "Fern Owl"},
            "state": "MERGED",
            "isDraft": false,
            "headRefName": "fix/delivery",
            "baseRefName": base,
            "updatedAt": "2026-07-26T14:00:00Z",
            "mergedAt": MERGED_AT,
            "reviewDecision": "APPROVED",
            "statusCheckRollup": null,
            "reviewThreads": {
                "pageInfo": {"hasNextPage": false, "endCursor": null},
                "nodes": [],
            },
        })
    }

    fn search_page(nodes: &[Value]) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "search": {
                    "issueCount": nodes.len(),
                    "pageInfo": {"hasNextPage": false, "endCursor": null},
                    "nodes": nodes,
                }
            }
        }))
    }

    /// Answers the merged search with `nodes` and every other search with no results
    async fn mount_merged(server: &MockServer, nodes: &[Value]) {
        Mock::given(method("POST"))
            .and(path("/api/graphql"))
            .and(body_partial_json(json!({"variables": {
                "query": "org:paper-grove is:pr is:merged author:fern-owl merged:>=2026-07-20",
            }})))
            .respond_with(search_page(nodes))
            .with_priority(1)
            .mount(server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/graphql"))
            .respond_with(search_page(&[]))
            .mount(server)
            .await;
    }

    async fn mount_runs(server: &MockServer, repo: &str, response: ResponseTemplate, calls: u64) {
        Mock::given(method("GET"))
            .and(path(format!(
                "/api/repos/{repo}/actions/workflows/main.yml/runs"
            )))
            .and(header("Authorization", "Bearer fixture-token"))
            .and(query_param("branch", "dev"))
            .and(query_param("event", "push"))
            .and(query_param("status", "success"))
            .and(query_param("per_page", "1"))
            .respond_with(response)
            .expect(calls)
            .mount(server)
            .await;
    }

    fn runs(created_at: &[&str]) -> ResponseTemplate {
        let runs = created_at
            .iter()
            .map(|at| json!({"id": 1, "created_at": at}))
            .collect::<Vec<_>>();
        ResponseTemplate::new(200)
            .set_body_json(json!({"total_count": runs.len(), "workflow_runs": runs}))
    }

    async fn fetch_staged(server: &MockServer) -> Vec<(String, u64, Staging)> {
        let client = client(&format!("{}/api", server.uri()))
            .with_staging_workflow(Some("main.yml".to_owned()));
        let cutoff = assert_ok!(STAGING_CUTOFF.parse());
        assert_ok!(client.fetch_since(cutoff).await)
            .into_iter()
            .map(|pr| (pr.repo, pr.number, pr.staging))
            .collect()
    }

    #[rstest]
    #[case::run_at_merge(runs(&[MERGED_AT]), Staging::Deployed)]
    #[case::run_before_merge(runs(&["2026-07-24T11:59:59Z"]), Staging::Pending)]
    #[case::missing_workflow(ResponseTemplate::new(404).set_body_json(json!({"message": "Not Found"})), Staging::Untracked)]
    #[case::no_actions_access(ResponseTemplate::new(403).set_body_json(json!({"message": "Resource not accessible by personal access token"})), Staging::Untracked)]
    #[tokio::test]
    async fn derives_staging_from_the_latest_successful_run(
        #[future(awt)] server: MockServer,
        #[case] response: ResponseTemplate,
        #[case] expected: Staging,
    ) {
        mount_merged(&server, &[merged_node("paper-grove/relay", 39, "dev")]).await;
        mount_runs(&server, "paper-grove/relay", response, 1).await;

        assert_eq!(
            fetch_staged(&server).await,
            [("paper-grove/relay".to_owned(), 39, expected)]
        );
    }

    #[rstest]
    #[tokio::test]
    async fn skips_prs_into_other_branches_and_requests_each_repo_once(
        #[future(awt)] server: MockServer,
    ) {
        mount_merged(
            &server,
            &[
                merged_node("paper-grove/relay", 39, "dev"),
                merged_node("paper-grove/relay", 40, "dev"),
                merged_node("paper-grove/relay", 41, "release"),
                merged_node("paper-grove/loom", 7, "dev"),
                merged_node("paper-grove/weave", 3, "hotfix"),
            ],
        )
        .await;
        mount_runs(
            &server,
            "paper-grove/relay",
            runs(&["2026-07-25T08:00:00Z"]),
            1,
        )
        .await;
        mount_runs(&server, "paper-grove/loom", runs(&[]), 1).await;
        mount_runs(&server, "paper-grove/weave", runs(&[]), 0).await;

        assert_eq!(
            fetch_staged(&server).await,
            [
                ("paper-grove/relay".to_owned(), 39, Staging::Deployed),
                ("paper-grove/relay".to_owned(), 40, Staging::Deployed),
                ("paper-grove/relay".to_owned(), 41, Staging::Untracked),
                ("paper-grove/loom".to_owned(), 7, Staging::Pending),
                ("paper-grove/weave".to_owned(), 3, Staging::Untracked),
            ]
        );
    }

    #[rstest]
    #[tokio::test]
    async fn a_rate_limited_runs_request_fails_the_fetch(#[future(awt)] server: MockServer) {
        mount_merged(&server, &[merged_node("paper-grove/relay", 39, "dev")]).await;
        mount_runs(
            &server,
            "paper-grove/relay",
            ResponseTemplate::new(403)
                .append_header("x-ratelimit-remaining", "0")
                .append_header("x-ratelimit-reset", "1784548800"),
            1,
        )
        .await;
        let client = client(&format!("{}/api", server.uri()))
            .with_staging_workflow(Some("main.yml".to_owned()));
        let cutoff = assert_ok!(STAGING_CUTOFF.parse());

        assert_matches!(
            assert_err!(client.fetch_since(cutoff).await),
            GitHubError::RateLimited { .. }
        );
    }
}
