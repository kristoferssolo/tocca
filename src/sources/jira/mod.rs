//! Jira: tickets assigned to the user, and status transitions.
//!
//! [`JiraClient`] talks to Jira Cloud REST API v3 on the user's site with the
//! account email and a classic API token (basic auth), so it acts with that
//! account's project permissions:
//!
//! - `POST /rest/api/3/search/jql` needs *Browse projects*.
//! - `GET` and `POST /rest/api/3/issue/{key}/transitions` need *Browse
//!   projects* and *Transition issues*. Without the latter, Jira lists no
//!   transitions, which surfaces as [`JiraError::NoMatchingTransition`] with
//!   nothing available.

mod adf;
mod error;
mod search;
mod transitions;

pub use crate::sources::jira::error::{JiraError, JiraErrorBody};
use crate::{
    domain::{Ticket, TicketKey},
    sources::jira::{
        search::{SEARCH_PATH, SearchPage, SearchRequest},
        transitions::{TransitionRequest, Transitions},
    },
};
use jiff::Timestamp;
use reqwest::{
    Client, RequestBuilder, Response, Url,
    header::{ACCEPT, RETRY_AFTER},
};
use serde::de::DeserializeOwned;
use std::{fmt, time::Duration};

/// A whole search can take several requests, but no single one should hang.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Client for one Jira Cloud site, signed in as one account.
pub struct JiraClient {
    http: Client,
    /// Base URL without a trailing slash, such as `https://acme.atlassian.net`.
    site: String,
    email: String,
    api_token: String,
}

impl JiraClient {
    /// Creates a client for `site`, such as `https://acme.atlassian.net`,
    /// that signs in with the account `email` and its API token.
    ///
    /// # Errors
    ///
    /// [`JiraError::Http`] if the HTTP client cannot be set up, such as when
    /// the TLS backend fails to load.
    pub fn new(
        site: &Url,
        email: impl Into<String>,
        api_token: impl Into<String>,
    ) -> Result<Self, JiraError> {
        let http = Client::builder().timeout(REQUEST_TIMEOUT).build()?;
        Ok(Self::with_http_client(http, site, email, api_token))
    }

    /// Creates a client reusing a caller-supplied `http` client so connection
    /// pools and TLS configuration are shared across sources.
    #[must_use]
    pub fn with_http_client(
        http: Client,
        site: &Url,
        email: impl Into<String>,
        api_token: impl Into<String>,
    ) -> Self {
        Self {
            http,
            site: site.as_str().trim_end_matches('/').to_owned(),
            email: email.into(),
            api_token: api_token.into(),
        }
    }

    /// Tickets assigned to the account that are not done, plus those that
    /// moved to a done status within the last `done_within_days` days, most
    /// recently updated first. Reads every page of results, logging and
    /// skipping individual issues that cannot be converted to tickets.
    ///
    /// # Errors
    ///
    /// Returns a [`JiraError`] if a request fails or its page cannot be decoded.
    pub async fn assigned_tickets(&self, done_within_days: u32) -> Result<Vec<Ticket>, JiraError> {
        let jql = search::assigned_jql(done_within_days);
        let mut tickets = Vec::new();
        let mut next_page_token: Option<String> = None;
        loop {
            let request = SearchRequest::new(&jql, next_page_token.as_deref());
            let page: SearchPage = self
                .send_for_json(self.http.post(self.url(SEARCH_PATH)).json(&request))
                .await?;
            next_page_token = page.next_page_token().map(str::to_owned);
            tickets.reserve(page.issue_count());
            tickets.extend(page.into_tickets(&self.site));
            if next_page_token.is_none() {
                return Ok(tickets);
            }
        }
    }

    /// Moves `key` to the status named `to_status`, ignoring case, through
    /// the first available transition that leads there.
    ///
    /// # Errors
    ///
    /// [`JiraError::NoMatchingTransition`] with the reachable statuses if no
    /// transition leads to `to_status`, or any [`JiraError`] from a request.
    pub async fn transition(&self, key: &TicketKey, to_status: &str) -> Result<(), JiraError> {
        let url = self.url(&transitions::transitions_path(key));
        let listed: Transitions = self.send_for_json(self.http.get(&url)).await?;
        let chosen = transitions::choose(key, &listed.transitions, to_status)?;
        self.send(self.http.post(&url).json(&TransitionRequest::from(chosen)))
            .await?;
        Ok(())
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.site)
    }

    async fn send_for_json<T: DeserializeOwned>(
        &self,
        request: RequestBuilder,
    ) -> Result<T, JiraError> {
        let body = self.send(request).await?.bytes().await?;
        serde_json::from_slice(&body).map_err(JiraError::Decode)
    }

    /// Signs and sends `request`, returning a successful response.
    async fn send(&self, request: RequestBuilder) -> Result<Response, JiraError> {
        let response = request
            .basic_auth(&self.email, Some(&self.api_token))
            .header(ACCEPT, "application/json")
            .send()
            .await?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let body = response.bytes().await?;
        Err(error::from_response(
            status,
            retry_after.as_deref(),
            &body,
            Timestamp::now(),
        ))
    }
}

/// Leaves out the API token.
impl fmt::Debug for JiraClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("JiraClient")
            .field("site", &self.site)
            .field("email", &self.email)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_ok, assert_some};
    use rstest::{fixture, rstest};
    use serde_json::{Value, json};
    use std::{assert_matches, fs};
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_json, header, method, path},
    };

    /// `dev@example.com:test-token`, base64-encoded.
    const BASIC_AUTH: &str = "Basic ZGV2QGV4YW1wbGUuY29tOnRlc3QtdG9rZW4=";
    const JQL: &str = "assignee = currentUser() AND (statusCategory != Done OR \
                       statusCategoryChangedDate >= -14d) ORDER BY updated DESC";

    fn fixture_json(name: &str) -> Value {
        let path = format!("{}/tests/fixtures/jira/{name}", env!("CARGO_MANIFEST_DIR"));
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    #[fixture]
    async fn server() -> MockServer {
        MockServer::start().await
    }

    fn client(server: &MockServer) -> JiraClient {
        let site = Url::parse(&server.uri()).unwrap();
        JiraClient::new(&site, "dev@example.com", "test-token").unwrap()
    }

    fn key() -> TicketKey {
        TicketKey::parse("DEMO-42").unwrap()
    }

    #[rstest]
    #[tokio::test]
    async fn assigned_tickets_reads_every_page(#[future(awt)] server: MockServer) {
        let fields = [
            "summary",
            "status",
            "updated",
            "description",
            "comment",
            "assignee",
            "parent",
            "subtasks",
            "issuelinks",
        ];
        Mock::given(method("POST"))
            .and(path("/rest/api/3/search/jql"))
            .and(header("authorization", BASIC_AUTH))
            .and(header("accept", "application/json"))
            .and(body_json(
                json!({ "jql": JQL, "fields": fields, "maxResults": 100 }),
            ))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(fixture_json("search_page_1.json")),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/rest/api/3/search/jql"))
            .and(header("authorization", BASIC_AUTH))
            .and(body_json(json!({
                "jql": JQL,
                "fields": fields,
                "maxResults": 100,
                "nextPageToken": "CAEaAggD",
            })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(fixture_json("search_page_2.json")),
            )
            .expect(1)
            .mount(&server)
            .await;

        let tickets = assert_ok!(client(&server).assigned_tickets(14).await);

        let keys: Vec<&str> = tickets.iter().map(|ticket| ticket.key.as_str()).collect();
        assert_eq!(keys, ["DEMO-42", "DEMO-57", "DEMO-31"]);
        assert_eq!(tickets[0].url, format!("{}/browse/DEMO-42", server.uri()));
    }

    #[rstest]
    #[case::invalid_key("/key", json!("DEMO_OPS-1"))]
    #[case::unknown_status_category("/fields/status/statusCategory/key", json!("undefined"))]
    #[case::invalid_timestamp("/fields/updated", json!("yesterday"))]
    #[tokio::test]
    async fn assigned_tickets_skips_bad_issues(
        #[future(awt)] server: MockServer,
        #[case] field: &str,
        #[case] invalid: Value,
    ) {
        let mut page = fixture_json("search_page_1.json");
        let issues = assert_some!(page.get_mut("issues").and_then(Value::as_array_mut));
        let mut issue = assert_some!(issues.first()).clone();
        *assert_some!(issue.pointer_mut("/key")) = json!("DEMO-1");
        *assert_some!(issue.pointer_mut(field)) = invalid;
        issues.insert(1, issue);
        Mock::given(method("POST"))
            .and(path(SEARCH_PATH))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "isLast": true, "issues": issues })),
            )
            .expect(1)
            .mount(&server)
            .await;

        let tickets = assert_ok!(client(&server).assigned_tickets(14).await);

        let keys: Vec<&str> = tickets.iter().map(|ticket| ticket.key.as_str()).collect();
        assert_eq!(keys, ["DEMO-42", "DEMO-57"]);
    }

    #[rstest]
    #[tokio::test]
    async fn transition_posts_the_transition_to_the_requested_status(
        #[future(awt)] server: MockServer,
    ) {
        Mock::given(method("GET"))
            .and(path("/rest/api/3/issue/DEMO-42/transitions"))
            .and(header("authorization", BASIC_AUTH))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(fixture_json("transitions.json")),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/rest/api/3/issue/DEMO-42/transitions"))
            .and(header("authorization", BASIC_AUTH))
            .and(body_json(json!({ "transition": { "id": "31" } })))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;

        assert_ok!(client(&server).transition(&key(), "in review").await);
    }

    #[rstest]
    #[tokio::test]
    async fn transition_without_a_match_changes_nothing(#[future(awt)] server: MockServer) {
        Mock::given(method("GET"))
            .and(path("/rest/api/3/issue/DEMO-42/transitions"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(fixture_json("transitions.json")),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .mount(&server)
            .await;

        assert_matches!(
            client(&server).transition(&key(), "Closed").await,
            Err(JiraError::NoMatchingTransition { available, .. })
                if available == ["In Progress", "In Review", "Done"]
        );
    }

    #[rstest]
    #[tokio::test]
    async fn rate_limiting_reports_the_requested_wait(#[future(awt)] server: MockServer) {
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "30"))
            .mount(&server)
            .await;

        assert_matches!(
            client(&server).assigned_tickets(14).await,
            Err(JiraError::RateLimited { retry_after: Some(wait) })
                if wait == Duration::from_secs(30)
        );
    }

    #[rstest]
    #[tokio::test]
    async fn missing_issue_reports_jira_messages(#[future(awt)] server: MockServer) {
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(404).set_body_json(fixture_json("error_not_found.json")),
            )
            .mount(&server)
            .await;

        assert_matches!(
            client(&server).transition(&key(), "Done").await,
            Err(JiraError::NotFound(body)) if body.error_messages
                == ["Issue does not exist or you do not have permission to see it."]
        );
    }

    #[rstest]
    #[tokio::test]
    async fn rejected_credentials_are_reported(#[future(awt)] server: MockServer) {
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;

        assert_matches!(
            client(&server).assigned_tickets(14).await,
            Err(JiraError::Unauthorized(_))
        );
    }

    #[rstest]
    #[tokio::test]
    async fn unexpected_success_bodies_are_decode_errors(#[future(awt)] server: MockServer) {
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>login</html>"))
            .mount(&server)
            .await;

        assert_matches!(
            client(&server).assigned_tickets(14).await,
            Err(JiraError::Decode(_))
        );
    }
}
