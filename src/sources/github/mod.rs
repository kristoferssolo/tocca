//! Pull requests the user authored, was asked to review, or already reviewed

mod graphql;
mod model;

use crate::{
    domain::{PrRole, PullRequest},
    sources::github::{
        graphql::{GraphQlClient, SearchData, SearchVariables, ThreadData, ThreadVariables},
        model::{Page, PullRequestNode, ReviewThread, State},
    },
};
use jiff::{SignedDuration, Timestamp, tz::TimeZone};
use reqwest::StatusCode;
use std::{collections::HashSet, time::Duration};
use thiserror::Error;

/// Reusable client for one GitHub account and organization
pub struct GitHubClient {
    graphql: GraphQlClient,
    organization: String,
    login: String,
    ticket_projects: Vec<String>,
}

/// An error fetching pull requests or review threads
#[derive(Debug, Error)]
pub enum GitHubError {
    #[error("invalid GitHub API base URL")]
    InvalidApiBase,
    #[error("invalid GitHub organization or login")]
    InvalidSearchIdentity,
    #[error("invalid characters in GitHub token")]
    InvalidToken,
    #[error("GitHub rejected the token")]
    Unauthorized,
    #[error("GitHub rate limit exceeded")]
    RateLimited {
        retry_after: Option<Duration>,
        resets_at: Option<Timestamp>,
    },
    #[error("GitHub returned HTTP {0}")]
    Http(StatusCode),
    #[error("GitHub GraphQL errors: {messages:?}")]
    GraphQl { messages: Vec<String> },
    #[error("GitHub request failed")]
    Request(#[from] reqwest::Error),
    #[error("could not decode GitHub's GraphQL response")]
    Decode(#[from] serde_json::Error),
    #[error("GitHub GraphQL response is missing {0}")]
    MissingData(&'static str),
    #[error("GitHub returned an invalid pagination cursor")]
    InvalidCursor,
    #[error("GitHub search found {count} matches, exceeding its 1,000-result limit")]
    SearchLimit { count: u32 },
    #[error("the GitHub merged PR lookback is out of range")]
    InvalidLookback(#[source] jiff::Error),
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
        })
    }

    pub(crate) fn from_owned_config_with_http_client(
        http: reqwest::Client,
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
        })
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
        let ticket_projects: Vec<&str> = self.ticket_projects.iter().map(String::as_str).collect();
        let mut seen = HashSet::new();
        let mut pull_requests = Vec::new();
        // A PR can match both reviewer searches after a re-request
        for search in [
            Search::Authored,
            Search::Requested,
            Search::Reviewed,
            Search::Merged { cutoff },
        ] {
            self.fetch_search(search, &ticket_projects, &mut seen, &mut pull_requests)
                .await?;
        }
        Ok(pull_requests)
    }

    async fn fetch_search(
        &self,
        search: Search,
        ticket_projects: &[&str],
        seen: &mut HashSet<String>,
        pull_requests: &mut Vec<PullRequest>,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Checks, PrState, ReviewDecision, TicketKey};
    use claims::{assert_err, assert_ok};
    use rstest::{fixture, rstest};
    use serde_json::{Value, json};
    use std::assert_matches;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_json, header, method, path},
    };

    const AUTHORED: &str = include_str!("../../../tests/fixtures/github/authored.json");
    const AUTHORED_NEXT: &str = include_str!("../../../tests/fixtures/github/authored-next.json");
    const REQUESTED: &str = include_str!("../../../tests/fixtures/github/requested.json");
    const REVIEWED: &str = include_str!("../../../tests/fixtures/github/reviewed.json");
    const MERGED: &str = include_str!("../../../tests/fixtures/github/merged.json");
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
            json!({"query": query, "cursor": cursor, "includeThreads": include_threads}),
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
        let summaries: Vec<_> = pull_requests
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
            .collect();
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
            ],
        );
        let unanswered: Vec<_> = pull_requests[0]
            .unanswered
            .iter()
            .map(|message| message.text.as_str())
            .collect();
        assert_eq!(
            unanswered,
            [
                "Can we retry after a timeout?",
                "Please keep the original error."
            ]
        );
        claims::assert_some_eq!(
            pull_requests[1].ticket.as_ref(),
            &claims::assert_some!(TicketKey::parse("APP-215"))
        );
    }

    #[rstest]
    #[case::unauthorized(ResponseTemplate::new(401), |error| assert_matches!(error, GitHubError::Unauthorized))]
    #[case::forbidden(ResponseTemplate::new(403).set_body_json(json!({"message": "Resource not accessible"})), |error| assert_matches!(error, GitHubError::Http(StatusCode::FORBIDDEN)))]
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
}
