//! Jira: tickets assigned to the user, status transitions, and relations
//! between tickets.
//!
//! [`JiraClient`] talks to Jira Cloud REST API v3 on the user's site with the
//! account email and a classic API token (basic auth), so it acts with that
//! account's project permissions:
//!
//! - `POST /rest/api/3/search/jql` and `GET /rest/api/3/issue/{key}` need
//!   *Browse projects*. `GET /rest/api/3/myself` needs only a signed-in account.
//! - `GET` and `POST /rest/api/3/issue/{key}/transitions` need *Browse
//!   projects* and *Transition issues*. Without the latter, Jira lists no
//!   transitions, which surfaces as [`JiraError::NoMatchingTransition`] with
//!   nothing available.
//! - `GET /rest/api/3/issueLinkType` needs *Browse projects* in some project.
//! - `POST /rest/api/3/issueLink` needs *Browse projects* for both issues and
//!   *Link issues* in the project of the outward issue.
//! - `PUT /rest/api/3/issue/{key}` needs *Browse projects* and *Edit issues*.
//! - `GET /rest/api/3/attachment/content/{id}` needs *Browse projects* for
//!   the attachment's issue.

mod adf;
mod attachments;
mod error;
mod links;
mod search;
mod transitions;

pub use crate::sources::jira::error::{JiraError, JiraErrorBody};
use crate::{
    domain::{LinkType, Ticket, TicketKey},
    sources::jira::{
        links::{IssueLinkTypes, LinkRequest, ParentRequest},
        search::{Issue, Myself, SEARCH_PATH, SearchPage, SearchRequest},
        transitions::{IssueStatus, Transition, TransitionRequest, Transitions},
    },
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use dioxus::logger::tracing::warn;
use jiff::Timestamp;
use reqwest::{
    Client, RequestBuilder, Response, StatusCode, Url,
    header::{ACCEPT, AUTHORIZATION, HeaderValue, RETRY_AFTER},
    redirect::Policy,
};
use serde::de::DeserializeOwned;
use std::{
    collections::HashMap,
    fmt,
    sync::{Mutex, OnceLock},
    time::Duration,
};

const MYSELF_PATH: &str = "/rest/api/3/myself";

/// A whole search can take several requests, but no single one should hang.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// How many to-do statuses [`JiraClient::transition`] steps through at most
/// on the way to the requested status.
const MAX_TO_DO_STEPS: usize = 3;

/// Client for one Jira Cloud site, signed in as one account.
pub struct JiraClient {
    http: Client,
    /// Base URL without a trailing slash, such as `https://acme.atlassian.net`.
    site: String,
    site_url: Url,
    email: String,
    api_token: String,
    authorization: Option<HeaderValue>,
    /// The signed-in account's id, read once from `/myself`
    account_id: OnceLock<String>,
    /// Media Services file id by attachment id, or `None` when Jira did not
    /// tell. Attachments never change, so each is asked about once.
    media_ids: Mutex<HashMap<String, Option<String>>>,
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
        let http = Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .redirect(Policy::none())
            .build()?;
        Ok(Self::with_http_client(http, site, email, api_token))
    }

    /// Creates a client reusing a caller-supplied `http` client so connection
    /// pools and TLS configuration are shared across sources. `http` must not
    /// follow redirects: the client follows them itself, so that the account's
    /// credentials go only to the site.
    #[must_use]
    pub fn with_http_client(
        http: Client,
        site: &Url,
        email: impl Into<String>,
        api_token: impl Into<String>,
    ) -> Self {
        let email = email.into();
        let api_token = api_token.into();
        let mut raw = String::with_capacity(
            email
                .len()
                .saturating_add(1)
                .saturating_add(api_token.len()),
        );
        raw.push_str(&email);
        raw.push(':');
        raw.push_str(&api_token);
        let mut header = String::from("Basic ");
        STANDARD.encode_string(&raw, &mut header);
        let authorization = HeaderValue::from_str(&header).ok().map(|mut value| {
            value.set_sensitive(true);
            value
        });
        Self {
            http,
            site: site.as_str().trim_end_matches('/').to_owned(),
            site_url: site.clone(),
            email,
            api_token,
            authorization,
            account_id: OnceLock::new(),
            media_ids: Mutex::default(),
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
        self.search(&search::assigned_jql(done_within_days), None)
            .await
    }

    /// The tickets `keys`, whoever they are assigned to, in the order of
    /// `keys`. A ticket that is not the account's own is marked
    /// [`Ticket::not_mine`]. A key that does not exist or that the account may
    /// not see comes back as a placeholder with [`Ticket::unavailable`] set.
    ///
    /// One search reads them all. Jira rejects a search that names a missing
    /// key, so then each ticket is read on its own.
    ///
    /// # Errors
    ///
    /// Any [`JiraError`] from a request other than a missing or hidden key.
    pub async fn tickets(&self, keys: &[TicketKey]) -> Result<Vec<Ticket>, JiraError> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let me = self.account_id().await?;
        let found = match self.search(&search::keys_jql(keys), Some(me)).await {
            Ok(found) => found,
            Err(JiraError::Status {
                status: StatusCode::BAD_REQUEST,
                ..
            }) => {
                let mut found = Vec::with_capacity(keys.len());
                for key in keys {
                    let path = search::issue_path(key);
                    let issue: Issue =
                        match self.send_for_json(self.http.get(self.url(&path))).await {
                            Ok(issue) => issue,
                            Err(JiraError::NotFound(_) | JiraError::Forbidden(_)) => continue,
                            Err(error) => return Err(error),
                        };
                    found.extend(self.ticket(issue, Some(me)).await);
                }
                found
            }
            Err(error) => return Err(error),
        };
        let mut by_key = found
            .into_iter()
            .map(|ticket| (ticket.key.clone(), ticket))
            .collect::<HashMap<_, _>>();
        Ok(keys
            .iter()
            .map(|key| {
                by_key.remove(key).unwrap_or_else(|| {
                    search::unavailable(
                        &self.site,
                        key.clone(),
                        format!(
                            "Jira did not return {key}. It may not exist, or this account \
                             may not see it."
                        ),
                    )
                })
            })
            .collect())
    }

    /// The display name of the signed-in account, or its id when Jira gives
    /// no name. One read-only request, which checks the site and token.
    ///
    /// # Errors
    ///
    /// Returns a [`JiraError`] if the request fails or Jira refuses it.
    pub async fn signed_in_as(&self) -> Result<String, JiraError> {
        let myself: Myself = self
            .send_for_json(self.http.get(self.url(MYSELF_PATH)))
            .await?;
        Ok(myself.display_name.unwrap_or(myself.account_id))
    }

    /// The signed-in account's id, asked of Jira once
    async fn account_id(&self) -> Result<&str, JiraError> {
        if let Some(id) = self.account_id.get() {
            return Ok(id);
        }
        let myself: Myself = self
            .send_for_json(self.http.get(self.url(MYSELF_PATH)))
            .await?;
        Ok(self.account_id.get_or_init(|| myself.account_id))
    }

    /// Every page of the search `jql`, read as the account `me` when given
    async fn search(&self, jql: &str, me: Option<&str>) -> Result<Vec<Ticket>, JiraError> {
        let mut tickets = Vec::new();
        let mut next_page_token: Option<String> = None;
        loop {
            let request = SearchRequest::new(jql, next_page_token.as_deref());
            let page: SearchPage = self
                .send_for_json(self.http.post(self.url(SEARCH_PATH)).json(&request))
                .await?;
            next_page_token = page.next_page_token().map(str::to_owned);
            tickets.reserve(page.issue_count());
            for issue in page.into_issues() {
                tickets.extend(self.ticket(issue, me).await);
            }
            if next_page_token.is_none() {
                return Ok(tickets);
            }
        }
    }

    /// `issue` as a ticket read as the account `me`, learning which
    /// attachments its media shows first. Warns and gives `None` when the
    /// issue is malformed.
    async fn ticket(&self, issue: Issue, me: Option<&str>) -> Option<Ticket> {
        let by_media_id = self.media_ids(&issue).await;
        search::ticket(&self.site, issue, me, by_media_id)
            .inspect_err(|error| {
                warn!(
                    failure = %error.failure_kind(),
                    "Skipping a malformed Jira issue"
                );
            })
            .ok()
    }

    /// Moves `key` to the status named `to_status`, ignoring case, through
    /// the first available transition that leads there.
    ///
    /// When none does and the issue has not started, it first steps through
    /// other to-do statuses while each step has exactly one to go to, as in
    /// `To Do`, then `Ready for development`, then `In Progress`. Jira lists
    /// transitions only from the current status, so the path cannot be
    /// planned ahead; staying within to do keeps a dead end harmless, since
    /// the issue still has not started.
    ///
    /// # Errors
    ///
    /// [`JiraError::NoMatchingTransition`] with the reachable statuses if no
    /// transition leads to `to_status` and no step was taken,
    /// [`JiraError::StuckOnTheWay`] if steps were taken but none led there,
    /// or any [`JiraError`] from a request.
    pub async fn transition(&self, key: &TicketKey, to_status: &str) -> Result<(), JiraError> {
        let url = self.url(&transitions::transitions_path(key));
        let mut listed: Transitions = self.send_for_json(self.http.get(&url)).await?;
        let mut error = match transitions::choose(key, &listed.transitions, to_status) {
            Ok(chosen) => return self.take_transition(&url, chosen).await,
            Err(error) => error,
        };
        let current: IssueStatus = self
            .send_for_json(
                self.http
                    .get(self.url(&transitions::issue_status_path(key))),
            )
            .await?;
        if !current.is_to_do() {
            return Err(error);
        }
        let mut visited = vec![current.name().to_lowercase()];
        let mut reached = None;
        for _ in 0..MAX_TO_DO_STEPS {
            let Some(step) = transitions::to_do_step(&listed.transitions, &visited) else {
                break;
            };
            self.take_transition(&url, step).await?;
            visited.push(step.target().to_lowercase());
            reached = Some(step.target().to_owned());
            listed = self.send_for_json(self.http.get(&url)).await?;
            error = match transitions::choose(key, &listed.transitions, to_status) {
                Ok(chosen) => return self.take_transition(&url, chosen).await,
                Err(error) => error,
            };
        }
        match (reached, error) {
            (Some(reached), JiraError::NoMatchingTransition { available, .. }) => {
                Err(JiraError::StuckOnTheWay {
                    key: key.clone(),
                    requested: to_status.to_owned(),
                    reached,
                    available,
                })
            }
            (_, error) => Err(error),
        }
    }

    async fn take_transition(&self, url: &str, transition: &Transition) -> Result<(), JiraError> {
        self.send(
            self.http
                .post(url)
                .json(&TransitionRequest::from(transition)),
        )
        .await?;
        Ok(())
    }

    /// The site's issue link types, such as `Blocks`, with their wording.
    ///
    /// # Errors
    ///
    /// [`JiraError::NotFound`] when the site has linking turned off, or any
    /// [`JiraError`] from the request.
    pub async fn link_types(&self) -> Result<Vec<LinkType>, JiraError> {
        let listed: IssueLinkTypes = self
            .send_for_json(self.http.get(self.url(links::LINK_TYPES_PATH)))
            .await?;
        Ok(listed.into())
    }

    /// Links `from` to `to` with the link type named `link_type`, ignoring
    /// case, so that `from` reads in the type's outward wording, as in
    /// `from blocks to`.
    ///
    /// # Errors
    ///
    /// [`JiraError::UnknownLinkType`] when the site has no such type, which
    /// sends nothing; [`JiraError::TooManyLinks`] when an issue has reached
    /// the site's link limit; [`JiraError::NotFound`] when an issue is
    /// missing or the account may not link it; or any [`JiraError`] from a
    /// request.
    pub async fn link(
        &self,
        from: &TicketKey,
        to: &TicketKey,
        link_type: &str,
    ) -> Result<(), JiraError> {
        let types = self.link_types().await?;
        let kind = links::find_type(&types, link_type)?;
        let request = LinkRequest::new(kind, from, to);
        self.send(self.http.post(self.url(links::LINK_PATH)).json(&request))
            .await
            .map_err(links::link_error)?;
        Ok(())
    }

    /// Makes `parent` the parent of `key`.
    ///
    /// # Errors
    ///
    /// [`JiraError::ParentRejected`] when Jira refuses that parent, such as
    /// for issue types the hierarchy does not allow, or any [`JiraError`]
    /// from the request.
    pub async fn set_parent(&self, key: &TicketKey, parent: &TicketKey) -> Result<(), JiraError> {
        let request = ParentRequest::new(parent);
        self.send(
            self.http
                .put(self.url(&links::issue_path(key)))
                .json(&request),
        )
        .await
        .map_err(|error| links::parent_error(error, key, parent))?;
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
        let response = self
            .sign(request)
            .header(ACCEPT, "application/json")
            .send()
            .await?;
        if response.status().is_success() {
            return Ok(response);
        }
        Err(failure(response).await)
    }

    fn sign(&self, request: RequestBuilder) -> RequestBuilder {
        match &self.authorization {
            Some(header) => request.header(AUTHORIZATION, header.clone()),
            None => request.basic_auth(&self.email, Some(&self.api_token)),
        }
    }
}

/// The error an unsuccessful `response` stands for
async fn failure(response: Response) -> JiraError {
    let status = response.status();
    let retry_after = response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let body = match response.bytes().await {
        Ok(body) => body,
        Err(error) => return error.into(),
    };
    error::from_response(status, retry_after.as_deref(), &body, Timestamp::now())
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
    use crate::domain::StatusCategory;
    use claims::{assert_ok, assert_some};
    use rstest::{fixture, rstest};
    use serde_json::{Value, json};
    use std::{assert_matches, fs};
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_json, header, method, path, query_param},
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
            "attachment",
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

        let keys = tickets
            .iter()
            .map(|ticket| ticket.key.as_str())
            .collect::<Vec<_>>();
        assert_eq!(keys, ["DEMO-42", "DEMO-57", "DEMO-31"]);
        assert_eq!(tickets[0].url, format!("{}/browse/DEMO-42", server.uri()));
        assert_eq!(tickets[2].status, "Done");
        assert_eq!(tickets[2].category, StatusCategory::Done);
    }

    /// An issue shaped like a real one: a screenshot that `alt` names, and a
    /// file linked within text that only its Media Services id names
    fn issue_with_attachments() -> Value {
        let attachment = |id: &str, filename: &str, mime_type: &str| {
            json!({
                "id": id,
                "filename": filename,
                "mimeType": mime_type,
                "size": 166_533,
                "created": "2026-12-14T11:19:29.246+0200",
                "content": format!("https://jira-prod.example.test/rest/api/3/attachment/content/{id}"),
            })
        };
        json!({
            "key": "DEMO-70",
            "fields": {
                "summary": "Show the purchase amount",
                "status": { "name": "To Do", "statusCategory": { "key": "new" } },
                "updated": "2026-12-14T09:23:44.000+0000",
                "description": { "type": "doc", "version": 1, "content": [{ "type": "bulletList", "content": [
                    { "type": "listItem", "content": [
                        { "type": "paragraph", "content": [{ "type": "text", "text": "Screenshot:" }] },
                        { "type": "mediaSingle", "attrs": { "layout": "align-start" }, "content": [
                            { "type": "media", "attrs": {
                                "type": "file", "id": "media-shot", "alt": "shot (6).png",
                                "collection": "", "width": 1349, "height": 664,
                            } },
                        ] },
                    ] },
                    { "type": "listItem", "content": [
                        { "type": "paragraph", "content": [
                            { "type": "text", "text": "Docs: " },
                            { "type": "mediaInline", "attrs": { "type": "file", "id": "media-json", "collection": "" } },
                        ] },
                    ] },
                ] }] },
                "attachment": [
                    attachment("10001", "shot (6).png", "image/png"),
                    attachment("10002", "api(1).json", "text/plain"),
                    attachment("10003", "unused.txt", "text/plain"),
                ],
            },
        })
    }

    /// The answer for the first attachment: its media redirect, or a refusal
    /// that must neither repeat nor stop the lookup of the others
    #[rstest]
    #[case::redirect(Some("media-shot"))]
    #[case::refused(None)]
    #[tokio::test]
    async fn media_refers_to_attachments_asking_jira_once_which_file_each_is(
        #[future(awt)] server: MockServer,
        #[case] first_media_id: Option<&str>,
    ) {
        Mock::given(method("POST"))
            .and(path(SEARCH_PATH))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "isLast": true, "issues": [issue_with_attachments()] })),
            )
            .expect(2)
            .mount(&server)
            .await;
        for (id, media_id) in [
            ("10001", first_media_id),
            ("10002", Some("media-json")),
            ("10003", Some("media-old")),
        ] {
            let response = media_id.map_or_else(
                || ResponseTemplate::new(403),
                |media_id| {
                    ResponseTemplate::new(303).insert_header(
                        "Location",
                        format!("https://api.media.atlassian.com/file/{media_id}/binary?token=t")
                            .as_str(),
                    )
                },
            );
            Mock::given(method("GET"))
                .and(path(format!("/rest/api/3/attachment/content/{id}")))
                .and(header("authorization", BASIC_AUTH))
                .respond_with(response)
                .expect(1)
                .mount(&server)
                .await;
        }
        let client = client(&server);

        let first = assert_ok!(client.assigned_tickets(14).await);
        let second = assert_ok!(client.assigned_tickets(14).await);

        assert_eq!(first, second);
        let discussion = &assert_some!(first.first()).discussion;
        assert_eq!(
            discussion.description,
            "• Screenshot:\n    <attachment:10001|shot (6).png>\n• Docs: <attachment:10002|api(1).json>"
        );
        let files = discussion
            .attachments
            .iter()
            .map(|file| (file.filename.as_str(), file.url.clone()))
            .collect::<Vec<_>>();
        assert_eq!(
            files,
            [
                (
                    "shot (6).png",
                    format!("{}/rest/api/3/attachment/content/10001", server.uri())
                ),
                (
                    "api(1).json",
                    format!("{}/rest/api/3/attachment/content/10002", server.uri())
                ),
            ]
        );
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

        let keys = tickets
            .iter()
            .map(|ticket| ticket.key.as_str())
            .collect::<Vec<_>>();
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
        mount_status(&server, "In Progress", "indeterminate").await;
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

    async fn mount_status(server: &MockServer, name: &str, category: &str) {
        Mock::given(method("GET"))
            .and(path("/rest/api/3/issue/DEMO-42"))
            .and(query_param("fields", "status"))
            .and(header("authorization", BASIC_AUTH))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "fields": {
                    "status": { "name": name, "statusCategory": { "key": category } },
                },
            })))
            .mount(server)
            .await;
    }

    fn transition_to(id: &str, status: &str, category: &str) -> Value {
        json!({ "id": id, "to": { "name": status, "statusCategory": { "key": category } } })
    }

    /// Answers the `n`th listing of transitions, counting from 0, with
    /// `transitions`, and every later one with the last listing mounted.
    async fn mount_listing(server: &MockServer, n: u8, transitions: Vec<Value>, last: bool) {
        let mock = Mock::given(method("GET"))
            .and(path("/rest/api/3/issue/DEMO-42/transitions"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "transitions": transitions })),
            )
            .with_priority(n.saturating_add(1));
        let mock = if last { mock } else { mock.up_to_n_times(1) };
        mock.mount(server).await;
    }

    async fn expect_post(server: &MockServer, id: &str, times: u64) {
        Mock::given(method("POST"))
            .and(path("/rest/api/3/issue/DEMO-42/transitions"))
            .and(body_json(json!({ "transition": { "id": id } })))
            .respond_with(ResponseTemplate::new(204))
            .expect(times)
            .mount(server)
            .await;
    }

    /// The SEF workflow: To Do reaches In Progress only through Ready for
    /// development.
    fn from_to_do() -> Vec<Value> {
        vec![
            transition_to("121", "Won't do", "done"),
            transition_to("131", "To Do", "new"),
            transition_to("2", "Done", "done"),
            transition_to("8", "Ready for development", "new"),
        ]
    }

    #[rstest]
    #[tokio::test]
    async fn transition_steps_through_to_do_statuses(#[future(awt)] server: MockServer) {
        mount_status(&server, "To Do", "new").await;
        mount_listing(&server, 0, from_to_do(), false).await;
        mount_listing(
            &server,
            1,
            vec![
                transition_to("121", "Won't do", "done"),
                transition_to("131", "To Do", "new"),
                transition_to("4", "In Progress", "indeterminate"),
            ],
            true,
        )
        .await;
        expect_post(&server, "8", 1).await;
        expect_post(&server, "4", 1).await;

        assert_ok!(client(&server).transition(&key(), "In Progress").await);
    }

    #[rstest]
    #[tokio::test]
    async fn transition_does_not_guess_between_to_do_statuses(#[future(awt)] server: MockServer) {
        let mut transitions = from_to_do();
        transitions.push(transition_to("9", "Backlog", "new"));
        mount_status(&server, "To Do", "new").await;
        mount_listing(&server, 0, transitions, true).await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .mount(&server)
            .await;

        assert_matches!(
            client(&server).transition(&key(), "In Progress").await,
            Err(JiraError::NoMatchingTransition { available, .. })
                if available == ["Won't do", "To Do", "Done", "Ready for development", "Backlog"]
        );
    }

    #[rstest]
    #[tokio::test]
    async fn transition_names_where_a_dead_end_left_the_ticket(#[future(awt)] server: MockServer) {
        mount_status(&server, "To Do", "new").await;
        mount_listing(&server, 0, from_to_do(), false).await;
        mount_listing(
            &server,
            1,
            vec![
                transition_to("131", "To Do", "new"),
                transition_to("2", "Done", "done"),
            ],
            true,
        )
        .await;
        expect_post(&server, "8", 1).await;

        assert_matches!(
            client(&server).transition(&key(), "In Progress").await,
            Err(JiraError::StuckOnTheWay { reached, available, .. })
                if reached == "Ready for development" && available == ["To Do", "Done"]
        );
    }

    fn other_key() -> TicketKey {
        TicketKey::parse("DEMO-43").unwrap()
    }

    async fn mount_link_types(server: &MockServer) {
        Mock::given(method("GET"))
            .and(path("/rest/api/3/issueLinkType"))
            .and(header("authorization", BASIC_AUTH))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "issueLinkTypes": [
                    {
                        "id": "10000",
                        "name": "Blocks",
                        "inward": "is blocked by",
                        "outward": "blocks",
                        "self": "https://your-domain.atlassian.net/rest/api/3/issueLinkType/10000",
                    },
                    { "id": "10003", "name": "Relates", "inward": "relates to", "outward": "relates to" },
                ],
            })))
            .mount(server)
            .await;
    }

    #[rstest]
    #[tokio::test]
    async fn link_types_are_read_with_their_wording(#[future(awt)] server: MockServer) {
        mount_link_types(&server).await;

        let types = assert_ok!(client(&server).link_types().await);

        assert_eq!(
            types,
            [
                LinkType {
                    name: "Blocks".to_owned(),
                    inward: "is blocked by".to_owned(),
                    outward: "blocks".to_owned(),
                },
                LinkType {
                    name: "Relates".to_owned(),
                    inward: "relates to".to_owned(),
                    outward: "relates to".to_owned(),
                },
            ]
        );
    }

    #[rstest]
    #[tokio::test]
    async fn link_posts_the_from_ticket_as_the_outward_issue(#[future(awt)] server: MockServer) {
        mount_link_types(&server).await;
        Mock::given(method("POST"))
            .and(path("/rest/api/3/issueLink"))
            .and(header("authorization", BASIC_AUTH))
            .and(body_json(json!({
                "type": { "name": "Blocks" },
                "inwardIssue": { "key": "DEMO-43" },
                "outwardIssue": { "key": "DEMO-42" },
            })))
            .respond_with(ResponseTemplate::new(201))
            .expect(1)
            .mount(&server)
            .await;

        assert_ok!(client(&server).link(&key(), &other_key(), "blocks").await);
    }

    #[rstest]
    #[tokio::test]
    async fn link_of_a_type_the_site_lacks_sends_nothing(#[future(awt)] server: MockServer) {
        mount_link_types(&server).await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(201))
            .expect(0)
            .mount(&server)
            .await;

        assert_matches!(
            client(&server).link(&key(), &other_key(), "Clones").await,
            Err(JiraError::UnknownLinkType { requested, available })
                if requested == "Clones" && available == ["Blocks", "Relates"]
        );
    }

    #[rstest]
    #[case::link_limit(413, "too_many")]
    #[case::missing_issue_or_permission(404, "not_found")]
    #[case::forbidden(403, "forbidden")]
    #[case::other(400, "status")]
    #[tokio::test]
    async fn link_failures_are_named(
        #[future(awt)] server: MockServer,
        #[case] status: u16,
        #[case] expected: &str,
    ) {
        mount_link_types(&server).await;
        Mock::given(method("POST"))
            .and(path("/rest/api/3/issueLink"))
            .respond_with(
                ResponseTemplate::new(status)
                    .set_body_json(json!({ "errorMessages": ["Jira said no"], "errors": {} })),
            )
            .mount(&server)
            .await;

        let error = client(&server)
            .link(&key(), &other_key(), "Blocks")
            .await
            .unwrap_err();

        let named = match &error {
            JiraError::TooManyLinks(_) => "too_many",
            JiraError::NotFound(_) => "not_found",
            JiraError::Forbidden(_) => "forbidden",
            JiraError::Status { .. } => "status",
            _ => "other",
        };
        assert_eq!(named, expected, "{error:?}");
        assert!(error.to_string().ends_with("Jira said no"), "{error}");
    }

    #[rstest]
    #[tokio::test]
    async fn set_parent_puts_only_the_parent_key(#[future(awt)] server: MockServer) {
        Mock::given(method("PUT"))
            .and(path("/rest/api/3/issue/DEMO-42"))
            .and(header("authorization", BASIC_AUTH))
            .and(body_json(
                json!({ "fields": { "parent": { "key": "DEMO-43" } } }),
            ))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;

        assert_ok!(client(&server).set_parent(&key(), &other_key()).await);
    }

    #[rstest]
    #[case::hierarchy(400, json!({ "parentId": "Given parent issue does not belong to appropriate hierarchy." }), "rejected")]
    #[case::parent_field(400, json!({ "parent": "Could not find issue by id or key." }), "rejected")]
    #[case::unprocessable(422, json!({}), "rejected")]
    #[case::other_field(400, json!({ "summary": "Field 'summary' cannot be set." }), "status")]
    #[case::forbidden(403, json!({}), "forbidden")]
    #[case::missing_issue(404, json!({}), "not_found")]
    #[tokio::test]
    async fn set_parent_failures_are_named(
        #[future(awt)] server: MockServer,
        #[case] status: u16,
        #[case] errors: Value,
        #[case] expected: &str,
    ) {
        Mock::given(method("PUT"))
            .respond_with(
                ResponseTemplate::new(status)
                    .set_body_json(json!({ "errorMessages": [], "errors": errors })),
            )
            .mount(&server)
            .await;

        let error = client(&server)
            .set_parent(&key(), &other_key())
            .await
            .unwrap_err();

        let named = match &error {
            JiraError::ParentRejected { key, parent, .. }
                if key.as_str() == "DEMO-42" && parent.as_str() == "DEMO-43" =>
            {
                "rejected"
            }
            JiraError::Status { .. } => "status",
            JiraError::Forbidden(_) => "forbidden",
            JiraError::NotFound(_) => "not_found",
            _ => "other",
        };
        assert_eq!(named, expected, "{error:?}");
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

    fn keys(raw: &[&str]) -> Vec<TicketKey> {
        raw.iter()
            .map(|key| assert_some!(TicketKey::parse(key)))
            .collect()
    }

    async fn mount_myself(server: &MockServer) {
        Mock::given(method("GET"))
            .and(path("/rest/api/3/myself"))
            .and(header("authorization", BASIC_AUTH))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "accountId": "557058:me" })),
            )
            .expect(1)
            .mount(server)
            .await;
    }

    fn summary(ticket: &Ticket) -> (&str, bool, Option<&str>) {
        (
            ticket.key.as_str(),
            ticket.not_mine,
            ticket.unavailable.as_deref(),
        )
    }

    const MISSING: &str =
        "Jira did not return DEMO-7. It may not exist, or this account may not see it.";

    #[rstest]
    #[tokio::test]
    async fn tickets_searches_the_keys_and_marks_others_and_missing_ones(
        #[future(awt)] server: MockServer,
    ) {
        mount_myself(&server).await;
        let mut page = fixture_json("search_page_1.json");
        page["isLast"] = json!(true);
        Mock::given(method("POST"))
            .and(path("/rest/api/3/search/jql"))
            .and(header("authorization", BASIC_AUTH))
            .and(body_json(json!({
                "jql": "key in (DEMO-57, DEMO-7, DEMO-42)",
                "fields": search::FIELDS,
                "maxResults": 100,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(page))
            .expect(2)
            .mount(&server)
            .await;
        let client = client(&server);
        let requested = keys(&["DEMO-57", "DEMO-7", "DEMO-42"]);

        let tickets = assert_ok!(client.tickets(&requested).await);
        assert_ok!(client.tickets(&requested).await);

        let summaries = tickets.iter().map(summary).collect::<Vec<_>>();
        assert_eq!(
            summaries,
            [
                ("DEMO-57", true, None),
                ("DEMO-7", true, Some(MISSING)),
                ("DEMO-42", false, None),
            ]
        );
        assert_eq!(tickets[1].url, format!("{}/browse/DEMO-7", server.uri()));
        assert!(
            tickets[2]
                .discussion
                .comments
                .iter()
                .any(|comment| comment.from_me)
        );
    }

    #[rstest]
    #[case::not_found(404)]
    #[case::forbidden(403)]
    #[tokio::test]
    async fn tickets_reads_each_key_when_the_search_names_a_missing_one(
        #[future(awt)] server: MockServer,
        #[case] missing_status: u16,
    ) {
        mount_myself(&server).await;
        Mock::given(method("POST"))
            .and(path("/rest/api/3/search/jql"))
            .respond_with(ResponseTemplate::new(400).set_body_json(json!({
                "errorMessages": ["An issue with key 'DEMO-7' does not exist for field 'key'."],
                "errors": {},
            })))
            .expect(1)
            .mount(&server)
            .await;
        let page = fixture_json("search_page_1.json");
        let issue = assert_some!(page.pointer("/issues/0")).clone();
        Mock::given(method("GET"))
            .and(path("/rest/api/3/issue/DEMO-42"))
            .and(query_param("fields", search::FIELDS.join(",")))
            .and(header("authorization", BASIC_AUTH))
            .respond_with(ResponseTemplate::new(200).set_body_json(issue))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/rest/api/3/issue/DEMO-7"))
            .respond_with(
                ResponseTemplate::new(missing_status)
                    .set_body_json(fixture_json("error_not_found.json")),
            )
            .expect(1)
            .mount(&server)
            .await;

        let tickets = assert_ok!(client(&server).tickets(&keys(&["DEMO-42", "DEMO-7"])).await);

        let summaries = tickets.iter().map(summary).collect::<Vec<_>>();
        assert_eq!(
            summaries,
            [("DEMO-42", false, None), ("DEMO-7", true, Some(MISSING))]
        );
    }

    #[rstest]
    #[tokio::test]
    async fn tickets_fails_when_jira_fails(#[future(awt)] server: MockServer) {
        mount_myself(&server).await;
        Mock::given(method("POST"))
            .and(path("/rest/api/3/search/jql"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;

        assert_matches!(
            client(&server).tickets(&keys(&["DEMO-42"])).await,
            Err(JiraError::Status { status, .. }) if status == StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[rstest]
    #[tokio::test]
    async fn tickets_sends_nothing_without_keys(#[future(awt)] server: MockServer) {
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&server)
            .await;

        assert_eq!(assert_ok!(client(&server).tickets(&[]).await), []);
    }
}
