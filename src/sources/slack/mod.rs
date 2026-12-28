//! Slack: threads and DMs that involve the user, and the review channel.
//!
//! [`SlackClient`] calls the Slack Web API with a user token (`xoxp-`), so it
//! sees what the user sees and posts as the user. It never uses
//! `search:read`. The methods it calls and the scopes they need:
//!
//! - `users.conversations` lists the user's conversations: `channels:read`,
//!   `groups:read`, `im:read`, `mpim:read`.
//! - `conversations.history` and `conversations.replies` read messages:
//!   `channels:history`, `groups:history`, `im:history`, `mpim:history`.
//! - `users.info` names authors, mentioned users, and DM partners: `users:read`.
//! - `chat.getPermalink` links to a thread: no scope.
//! - `chat.postMessage` shares a pull request for review: `chat:write`.
//! - `auth.test` checks the token in Settings: no scope.
//!
//! A sync makes one `users.conversations` call per 200 conversations and one
//! `conversations.history` call per conversation that is not excluded, which
//! dominates the count.
//! Replies, names, and permalinks are read only for threads that involve the
//! user, and names and permalinks are cached for the life of the client.

mod conversations;
mod error;
mod messages;
mod review;
#[cfg(feature = "sync")]
mod sync;
mod threads;
mod users;

#[cfg(feature = "sync")]
pub use crate::sources::slack::sync::SlackSource;
pub use crate::sources::slack::{
    error::SlackError,
    review::{SharedPullRequest, SharedPullRequests},
};
use crate::sources::slack::{
    error::SlackPayload,
    messages::{MessagePage, SlackMessage},
    users::UserInfo,
};
use jiff::Timestamp;
use reqwest::{
    Client, RequestBuilder, Url,
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue, RETRY_AFTER},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{time::sleep, try_join};

/// The Web API base URL for [`SlackClient::new`].
pub const API_BASE: &str = "https://slack.com/api";

/// A whole sync takes many requests, but no single one should hang.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Slack recommends at most 200 items per page.
const PAGE_SIZE: &str = "200";

/// How many times one request is retried after HTTP 429.
const MAX_RATE_LIMIT_RETRIES: usize = 3;

/// The longest `Retry-After` the client waits out itself. A longer one is
/// returned as [`SlackError::RateLimited`] for the caller to schedule.
const MAX_RETRY_WAIT: Duration = Duration::from_secs(30);

const HISTORY: &str = "conversations.history";
const PERMALINK: &str = "chat.getPermalink";

/// Client for one Slack workspace, signed in as one user.
pub struct SlackClient {
    http: Client,
    /// Base URL without a trailing slash, such as `https://slack.com/api`.
    api_base: String,
    token: String,
    authorization: Option<HeaderValue>,
    /// The user's Slack id, such as `U024BE7LH`.
    user_id: String,
    /// Jira project prefixes for [`crate::domain::TicketKey::find_in`].
    projects: Vec<String>,
    lookback: Duration,
    /// Lowercased names or ids of channels and DMs left out of synced threads.
    excluded: Vec<String>,
    /// Display names by user id.
    names: Mutex<HashMap<String, String>>,
    /// Permalinks by channel id and message `ts`, which never change.
    permalinks: Mutex<HashMap<String, HashMap<String, String>>>,
}

impl SlackClient {
    /// Creates a client for the Web API at `api_base`, usually [`API_BASE`],
    /// that acts as the user `user_id` with the user token `token`.
    ///
    /// `projects` are the Jira project prefixes to look for in messages, and
    /// `lookback` is how far back threads and review posts are read.
    ///
    /// # Errors
    ///
    /// [`SlackError::Http`] if the HTTP client cannot be set up, such as when
    /// the TLS backend fails to load.
    pub fn new(
        api_base: &Url,
        token: impl Into<String>,
        user_id: impl Into<String>,
        projects: Vec<String>,
        lookback: Duration,
    ) -> Result<Self, SlackError> {
        let http = Client::builder().timeout(REQUEST_TIMEOUT).build()?;
        Ok(Self::with_http_client(
            http, api_base, token, user_id, projects, lookback,
        ))
    }

    /// Creates a client reusing a caller-supplied `http` client so connection
    /// pools and TLS configuration are shared across sources.
    #[must_use]
    pub fn with_http_client(
        http: Client,
        api_base: &Url,
        token: impl Into<String>,
        user_id: impl Into<String>,
        projects: Vec<String>,
        lookback: Duration,
    ) -> Self {
        let token = token.into();
        let authorization =
            HeaderValue::from_str(&format!("Bearer {token}"))
                .ok()
                .map(|mut value| {
                    value.set_sensitive(true);
                    value
                });
        Self {
            http,
            api_base: api_base.as_str().trim_end_matches('/').to_owned(),
            token,
            authorization,
            user_id: user_id.into(),
            projects,
            lookback,
            excluded: Vec::new(),
            names: Mutex::default(),
            permalinks: Mutex::default(),
        }
    }

    /// Leaves the channels and DMs with these names or ids out of synced
    /// threads, in any case. A DM's name is the other person's or app's. Group
    /// DMs cannot be left out.
    #[must_use]
    pub fn excluding(mut self, conversations: Vec<String>) -> Self {
        self.excluded = conversations
            .into_iter()
            .map(|conversation| conversation.to_lowercase())
            .collect();
        self
    }

    /// The user name and id the token signs in as, through `auth.test`
    ///
    /// # Errors
    ///
    /// Returns a [`SlackError`] when Slack refuses the token or cannot be
    /// reached.
    pub async fn signed_in_as(&self) -> Result<(String, String), SlackError> {
        #[derive(Deserialize)]
        struct AuthTest {
            #[serde(default)]
            ok: bool,
            user: String,
            user_id: String,
        }
        impl SlackPayload for AuthTest {
            fn is_ok(&self) -> bool {
                self.ok
            }
        }
        // One request, without waiting out a rate limit, as befits a check.
        let url = self.url("auth.test");
        let AuthTest { user, user_id, .. } = self.send("auth.test", self.http.get(&url)).await?;
        Ok((user, user_id))
    }

    /// The start of the lookback window.
    fn oldest(&self) -> Timestamp {
        Timestamp::now()
            .saturating_sub(self.lookback)
            .unwrap_or(Timestamp::MIN)
    }

    fn project_prefixes(&self) -> Vec<&str> {
        self.projects.iter().map(String::as_str).collect()
    }

    /// Top-level messages of `channel` posted since `oldest`, newest first.
    /// Replies show up only when they were also sent to the channel.
    async fn history(
        &self,
        channel: &str,
        oldest: Timestamp,
    ) -> Result<Vec<SlackMessage>, SlackError> {
        let oldest = oldest.as_second().to_string();
        let query = [
            ("channel", channel),
            ("oldest", oldest.as_str()),
            ("limit", PAGE_SIZE),
        ];
        self.get_all::<MessagePage>(HISTORY, &query).await
    }

    /// Display names of `ids`, each read once per client.
    async fn names<'a>(
        &self,
        ids: impl IntoIterator<Item = &'a str>,
    ) -> Result<HashMap<String, String>, SlackError> {
        let mut names = HashMap::new();
        let mut missing = Vec::new();
        let mut missing_set = HashSet::new();
        {
            let cache = lock(&self.names);
            for id in ids {
                if names.contains_key(id) || !missing_set.insert(id) {
                    continue;
                }
                if let Some(name) = cache.get(id) {
                    names.insert(id.to_owned(), name.clone());
                } else {
                    missing.push(id);
                }
            }
        }
        if missing.is_empty() {
            return Ok(names);
        }
        let mut fetched = Vec::with_capacity(missing.len());
        let (chunks, remainder) = missing.as_chunks::<4>();
        for &[a, b, c, d] in chunks {
            let (ra, rb, rc, rd) = try_join!(
                self.fetch_name(a),
                self.fetch_name(b),
                self.fetch_name(c),
                self.fetch_name(d),
            )?;
            fetched.extend([(a, ra), (b, rb), (c, rc), (d, rd)]);
        }
        for &id in remainder {
            fetched.push((id, self.fetch_name(id).await?));
        }
        {
            let mut cache = lock(&self.names);
            for (id, name) in &fetched {
                cache.insert((*id).to_owned(), name.clone());
            }
        }
        for (id, name) in fetched {
            names.insert(id.to_owned(), name);
        }
        Ok(names)
    }

    /// Fetches the display name of `id` without touching the cache. A user
    /// Slack no longer finds keeps the id as a name, so one removed account
    /// does not fail a sync.
    async fn fetch_name(&self, id: &str) -> Result<String, SlackError> {
        match self.get::<UserInfo>(users::METHOD, &[("user", id)]).await {
            Ok(info) => Ok(info.display_name()),
            Err(SlackError::Api { code, .. }) if code == "user_not_found" => Ok(id.to_owned()),
            Err(error) => Err(error),
        }
    }

    /// The display name of `id`. A user Slack no longer finds keeps the id as
    /// a name, so one removed account does not fail a sync.
    async fn name(&self, id: &str) -> Result<String, SlackError> {
        let cached = lock(&self.names).get(id).cloned();
        if let Some(name) = cached {
            return Ok(name);
        }
        let name = self.fetch_name(id).await?;
        lock(&self.names).insert(id.to_owned(), name.clone());
        Ok(name)
    }

    /// A link to the message `ts` in `channel`.
    async fn permalink(&self, channel: &str, ts: &str) -> Result<String, SlackError> {
        let cached = lock(&self.permalinks)
            .get(channel)
            .and_then(|by_ts| by_ts.get(ts))
            .cloned();
        if let Some(permalink) = cached {
            return Ok(permalink);
        }
        let query = [("channel", channel), ("message_ts", ts)];
        let Permalink { permalink, .. } = self.get(PERMALINK, &query).await?;
        lock(&self.permalinks)
            .entry(channel.to_owned())
            .or_default()
            .insert(ts.to_owned(), permalink.clone());
        Ok(permalink)
    }

    /// Reads every page of a cursor-paginated method.
    async fn get_all<P: Page>(
        &self,
        method: &'static str,
        query: &[(&str, &str)],
    ) -> Result<Vec<P::Item>, SlackError> {
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let page: P = {
                let mut query = query.to_vec();
                if let Some(cursor) = &cursor {
                    query.push(("cursor", cursor));
                }
                self.get(method, &query).await?
            };
            let (page_items, next_cursor) = page.into_parts();
            items.extend(page_items);
            let following = next_cursor.filter(|cursor| !cursor.is_empty());
            if following.is_none() {
                return Ok(items);
            }
            if following == cursor {
                return Err(SlackError::RepeatedPage { method });
            }
            cursor = following;
        }
    }

    async fn get<T: SlackPayload>(
        &self,
        method: &'static str,
        query: &[(&str, &str)],
    ) -> Result<T, SlackError> {
        let url = self.url(method);
        self.call(method, || self.http.get(&url).query(query)).await
    }

    async fn post<T: SlackPayload>(
        &self,
        method: &'static str,
        body: &(impl Serialize + Sync),
    ) -> Result<T, SlackError> {
        let url = self.url(method);
        self.call(method, || {
            self.http
                .post(&url)
                .header(CONTENT_TYPE, "application/json; charset=utf-8")
                .json(body)
        })
        .await
    }

    fn url(&self, method: &str) -> String {
        format!("{}/{method}", self.api_base)
    }

    /// Sends the request that `request` builds, waiting out and retrying
    /// short rate limits. Slack does not act on a request it answers with
    /// 429, so retrying a post cannot post twice.
    async fn call<T: SlackPayload>(
        &self,
        method: &'static str,
        request: impl Fn() -> RequestBuilder,
    ) -> Result<T, SlackError> {
        let mut retries = 0..MAX_RATE_LIMIT_RETRIES;
        loop {
            // The guard takes a retry only for a short wait, so a long wait or
            // the last retry falls through with the error.
            let wait = match self.send(method, request()).await {
                Err(SlackError::RateLimited {
                    retry_after: Some(wait),
                    ..
                }) if wait <= MAX_RETRY_WAIT && retries.next().is_some() => wait,
                result => return result,
            };
            sleep(wait).await;
        }
    }

    /// Signs and sends `request`, decoding the body of a response with
    /// `"ok": true`.
    async fn send<T: SlackPayload>(
        &self,
        method: &'static str,
        request: RequestBuilder,
    ) -> Result<T, SlackError> {
        let request = match &self.authorization {
            Some(header) => request.header(AUTHORIZATION, header.clone()),
            None => request.bearer_auth(&self.token),
        };
        let response = request.send().await?;
        let status = response.status();
        if !status.is_success() {
            let retry_after = response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|value| value.to_str().ok());
            return Err(error::from_status(method, status, retry_after));
        }
        let body = response.bytes().await?;
        error::decode(method, &body)
    }
}

/// Leaves out the token.
impl fmt::Debug for SlackClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SlackClient")
            .field("api_base", &self.api_base)
            .field("user_id", &self.user_id)
            .field("projects", &self.projects)
            .field("lookback", &self.lookback)
            .finish_non_exhaustive()
    }
}

/// A cache stays usable after a panic elsewhere, since every entry is
/// written whole.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One page of a cursor-paginated method.
trait Page: SlackPayload {
    type Item;

    /// The items and the cursor of the next page, which Slack leaves empty
    /// or out on the last page.
    fn into_parts(self) -> (Vec<Self::Item>, Option<String>);
}

#[derive(Debug, Deserialize)]
struct ResponseMetadata {
    #[serde(default)]
    next_cursor: String,
}

/// Response of `chat.getPermalink`.
#[derive(Debug, Deserialize)]
struct Permalink {
    #[serde(default)]
    ok: bool,
    permalink: String,
}

impl SlackPayload for Permalink {
    fn is_ok(&self) -> bool {
        self.ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_err, assert_ok, assert_ok_eq};
    use rstest::{fixture, rstest};
    use serde_json::{Value, json};
    use std::{assert_matches, fs};
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path, query_param},
    };

    pub const TOKEN: &str = "xoxp-test-token";
    pub const ME: &str = "U0ME";

    pub fn fixture_json(name: &str) -> Value {
        let path = format!("{}/tests/fixtures/slack/{name}", env!("CARGO_MANIFEST_DIR"));
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    pub fn ok_json(body: &Value) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(body)
    }

    pub fn client(server: &MockServer) -> SlackClient {
        let api_base = Url::parse(&format!("{}/api", server.uri())).unwrap();
        SlackClient::new(
            &api_base,
            TOKEN,
            ME,
            vec!["DEMO".to_owned()],
            Duration::from_hours(24),
        )
        .unwrap()
    }

    #[fixture]
    pub async fn server() -> MockServer {
        MockServer::start().await
    }

    fn user_info(display_name: &str) -> Value {
        json!({
            "ok": true,
            "user": { "id": "U0ADA", "name": "ada", "profile": { "display_name": display_name } },
        })
    }

    #[rstest]
    #[tokio::test]
    async fn a_page_that_leads_to_itself_ends_the_read(#[future(awt)] server: MockServer) {
        Mock::given(method("GET"))
            .and(path("/api/conversations.history"))
            .respond_with(ok_json(&json!({
                "ok": true,
                "messages": [],
                "response_metadata": { "next_cursor": "again" },
            })))
            .expect(2)
            .mount(&server)
            .await;

        let error = assert_err!(client(&server).history("C1", Timestamp::UNIX_EPOCH).await);

        assert_matches!(error, SlackError::RepeatedPage { method: HISTORY });
    }

    #[rstest]
    #[tokio::test]
    async fn names_are_read_once_and_sent_with_the_token(#[future(awt)] server: MockServer) {
        Mock::given(method("GET"))
            .and(path("/api/users.info"))
            .and(header("authorization", "Bearer xoxp-test-token"))
            .and(query_param("user", "U0ADA"))
            .respond_with(ok_json(&user_info("ada")))
            .expect(1)
            .mount(&server)
            .await;
        let client = client(&server);

        assert_ok_eq!(client.name("U0ADA").await, "ada".to_owned());
        assert_ok_eq!(client.name("U0ADA").await, "ada".to_owned());
    }

    #[rstest]
    #[tokio::test]
    async fn unknown_users_are_named_by_id(#[future(awt)] server: MockServer) {
        Mock::given(path("/api/users.info"))
            .respond_with(ok_json(&json!({ "ok": false, "error": "user_not_found" })))
            .mount(&server)
            .await;

        assert_ok_eq!(client(&server).name("U0GONE").await, "U0GONE".to_owned());
    }

    #[rstest]
    #[tokio::test]
    async fn permalinks_are_read_once(#[future(awt)] server: MockServer) {
        Mock::given(method("GET"))
            .and(path("/api/chat.getPermalink"))
            .and(query_param("channel", "C0BILLING"))
            .and(query_param("message_ts", "1796979600.000400"))
            .respond_with(ok_json(&fixture_json("permalink.json")))
            .expect(1)
            .mount(&server)
            .await;
        let client = client(&server);
        let link = "https://northwind.slack.com/archives/C0BILLING/p1796979600000400";

        for _ in 0..2 {
            assert_ok_eq!(
                client.permalink("C0BILLING", "1796979600.000400").await,
                link.to_owned()
            );
        }
    }

    #[rstest]
    #[tokio::test]
    async fn short_rate_limits_are_waited_out(#[future(awt)] server: MockServer) {
        Mock::given(path("/api/users.info"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
            .up_to_n_times(2)
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(path("/api/users.info"))
            .respond_with(ok_json(&user_info("ada")))
            .expect(1)
            .mount(&server)
            .await;

        assert_ok!(client(&server).name("U0ADA").await);
    }

    #[rstest]
    #[case::long_wait("120", 1)]
    #[case::retries_exhausted("0", 4)]
    #[tokio::test]
    async fn rate_limits_are_reported_with_the_requested_wait(
        #[future(awt)] server: MockServer,
        #[case] retry_after: &str,
        #[case] attempts: u64,
    ) {
        Mock::given(path("/api/users.info"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", retry_after))
            .expect(attempts)
            .mount(&server)
            .await;
        let expected = Duration::from_secs(retry_after.parse().unwrap());

        assert_matches!(
            client(&server).name("U0ADA").await,
            Err(SlackError::RateLimited { method: "users.info", retry_after: Some(wait) })
                if wait == expected
        );
    }

    #[rstest]
    #[tokio::test]
    async fn a_sign_in_check_does_not_wait_out_a_rate_limit(#[future(awt)] server: MockServer) {
        Mock::given(path("/api/auth.test"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
            .expect(1)
            .mount(&server)
            .await;

        assert_matches!(
            client(&server).signed_in_as().await,
            Err(SlackError::RateLimited {
                method: "auth.test",
                ..
            })
        );
    }

    #[rstest]
    #[tokio::test]
    async fn errors_sent_with_http_200_are_reported(#[future(awt)] server: MockServer) {
        Mock::given(path("/api/users.info"))
            .respond_with(ok_json(&json!({ "ok": false, "error": "invalid_auth" })))
            .mount(&server)
            .await;

        assert_matches!(
            client(&server).name("U0ADA").await,
            Err(SlackError::InvalidAuth { code, .. }) if code == "invalid_auth"
        );
    }

    #[test]
    fn debug_output_leaves_out_the_token() {
        let api_base = Url::parse(API_BASE).unwrap();
        let client = SlackClient::new(&api_base, TOKEN, ME, Vec::new(), Duration::ZERO).unwrap();
        assert!(!format!("{client:?}").contains(TOKEN));
    }
}
