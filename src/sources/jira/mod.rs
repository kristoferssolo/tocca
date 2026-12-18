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
#[cfg(test)]
mod tests;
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
use dioxus::logger::tracing::warn;
use jiff::Timestamp;
use reqwest::{
    Client, RequestBuilder, Response, StatusCode, Url,
    header::{ACCEPT, RETRY_AFTER},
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
    email: String,
    api_token: String,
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
        Self {
            http,
            site: site.as_str().trim_end_matches('/').to_owned(),
            email: email.into(),
            api_token: api_token.into(),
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
        Ok(keys
            .iter()
            .map(|key| {
                found
                    .iter()
                    .find(|ticket| ticket.key == *key)
                    .cloned()
                    .unwrap_or_else(|| {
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
        request.basic_auth(&self.email, Some(&self.api_token))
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
