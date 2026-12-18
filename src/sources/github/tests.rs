use super::*;
use crate::domain::{Checks, Message, Person, PrState, ReviewDecision, Staging, TicketKey};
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
        ],
    );
    let approved_by_me = pull_requests
        .iter()
        .filter(|pr| pr.approved_by_me)
        .map(|pr| pr.number)
        .collect::<Vec<_>>();
    assert_eq!(approved_by_me, [43]);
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
            url: Some("https://github.com/paper-grove/relay/pull/41#discussion_r811".to_owned()),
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
    let client =
        client(&format!("{}/api", server.uri())).with_staging_workflow(Some("main.yml".to_owned()));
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
    let client =
        client(&format!("{}/api", server.uri())).with_staging_workflow(Some("main.yml".to_owned()));
    let cutoff = assert_ok!(STAGING_CUTOFF.parse());

    assert_matches!(
        assert_err!(client.fetch_since(cutoff).await),
        GitHubError::RateLimited { .. }
    );
}

#[rstest]
#[tokio::test]
async fn requests_no_runs_without_a_staging_workflow(#[future(awt)] server: MockServer) {
    mount_merged(&server, &[merged_node("paper-grove/relay", 39, "dev")]).await;
    mount_runs(&server, "paper-grove/relay", runs(&[]), 0).await;
    let client = client(&format!("{}/api", server.uri()));
    let cutoff = assert_ok!(STAGING_CUTOFF.parse());

    let pull_requests = assert_ok!(client.fetch_since(cutoff).await);
    assert_eq!(pull_requests[0].staging, Staging::Untracked);
    assert_some_eq!(pull_requests[0].merged_at, assert_ok!(MERGED_AT.parse()));
}
