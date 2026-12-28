use crate::sources::github::{
    GitHubError,
    model::{Page, PullRequestNode, ReviewThread},
};
use jiff::Timestamp;
use reqwest::{
    Client, Method, RequestBuilder, StatusCode, Url,
    header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue, RETRY_AFTER},
    redirect,
};
use serde::{
    Deserialize, Serialize,
    de::{DeserializeOwned, IgnoredAny},
};
use serde_json::value::RawValue;
use std::time::Duration;

const QUERY: &str = include_str!("pull_requests.graphql");

/// Authenticated client for GitHub's GraphQL endpoint and REST API
pub struct GraphQlClient {
    http: Client,
    api_base: Url,
    endpoint: Url,
    authorization: HeaderValue,
}

impl GraphQlClient {
    pub fn new(token: &str, api_base: &str) -> Result<Self, GitHubError> {
        let http = Client::builder()
            .user_agent("tocca")
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()?;
        Self::with_http_client(http, token, api_base)
    }

    pub fn with_http_client(
        http: Client,
        token: &str,
        api_base: &str,
    ) -> Result<Self, GitHubError> {
        let mut api_base = Url::parse(api_base).map_err(|_| GitHubError::InvalidApiBase)?;
        if !matches!(api_base.scheme(), "http" | "https")
            || api_base.query().is_some()
            || api_base.fragment().is_some()
            || !api_base.username().is_empty()
            || api_base.password().is_some()
        {
            return Err(GitHubError::InvalidApiBase);
        }
        api_base
            .path_segments_mut()
            .map_err(|()| GitHubError::InvalidApiBase)?
            .pop_if_empty();
        let endpoint = api_url(&api_base, ["graphql"])?;

        let mut authorization = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| GitHubError::InvalidToken)?;
        authorization.set_sensitive(true);

        Ok(Self {
            http,
            api_base,
            endpoint,
            authorization,
        })
    }

    /// Sends a REST `GET` to the path `segments` under the API base. Each
    /// segment is percent-encoded, so it cannot add path components.
    pub async fn get<'a, T: DeserializeOwned>(
        &self,
        segments: impl IntoIterator<Item = &'a str>,
        query: &[(&str, &str)],
    ) -> Result<T, GitHubError> {
        let request = self
            .http
            .get(api_url(&self.api_base, segments)?)
            .query(query);
        self.rest(request).await
    }

    /// Sends a REST change with a JSON `body` to the path `segments`, encoded
    /// as in [`Self::get`]
    pub async fn send(
        &self,
        method: Method,
        segments: &[&str],
        body: &(impl Serialize + Sync),
    ) -> Result<(), GitHubError> {
        let request = self
            .http
            .request(method, api_url(&self.api_base, segments.iter().copied())?)
            .json(body);
        let _: IgnoredAny = self.rest(request).await?;
        Ok(())
    }

    async fn rest<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T, GitHubError> {
        let response = request
            .header(AUTHORIZATION, self.authorization.clone())
            .header(ACCEPT, "application/vnd.github+json")
            .send()
            .await?;
        let status = response.status();
        let rate_limit = RateLimit::from_headers(response.headers());
        check_status(status, &rate_limit)?;
        let body = response.bytes().await?;
        if status == StatusCode::FORBIDDEN {
            return Err(forbidden(&body, &rate_limit));
        }
        Ok(serde_json::from_slice(&body)?)
    }

    /// Runs one of the sync queries
    pub async fn post<T: DeserializeOwned>(
        &self,
        operation_name: &str,
        variables: impl Serialize,
    ) -> Result<T, GitHubError> {
        self.post_document(QUERY, operation_name, variables).await
    }

    /// Runs the operation `operation_name` of a GraphQL `document`
    pub async fn post_document<T: DeserializeOwned>(
        &self,
        document: &'static str,
        operation_name: &str,
        variables: impl Serialize,
    ) -> Result<T, GitHubError> {
        let response = self
            .http
            .post(self.endpoint.clone())
            .header(AUTHORIZATION, self.authorization.clone())
            .json(&Request {
                query: document,
                operation_name,
                variables,
            })
            .send()
            .await?;
        let status = response.status();
        let rate_limit = RateLimit::from_headers(response.headers());
        check_status(status, &rate_limit)?;

        let body = response.bytes().await?;
        if status == StatusCode::FORBIDDEN {
            return Err(forbidden(&body, &rate_limit));
        }

        let response = serde_json::from_slice::<Response>(&body)?;
        if response.is_rate_limit() || (rate_limit.indicated() && response.data.is_none()) {
            return Err(rate_limit.error());
        }
        // Reject partial refreshes so missing PRs cannot be mistaken for closed ones
        if !response.errors.is_empty() {
            return Err(GitHubError::GraphQl {
                messages: response
                    .errors
                    .into_iter()
                    .map(|error| error.message)
                    .collect(),
            });
        }
        let data = response.data.ok_or(GitHubError::MissingData("data"))?;
        Ok(serde_json::from_str(data.get())?)
    }
}

fn api_url<'a>(
    api_base: &Url,
    segments: impl IntoIterator<Item = &'a str>,
) -> Result<Url, GitHubError> {
    let mut url = api_base.clone();
    url.path_segments_mut()
        .map_err(|()| GitHubError::InvalidApiBase)?
        .extend(segments);
    Ok(url)
}

/// Rejects statuses that fail whatever the body says. A 403 passes, because
/// only its body can tell a secondary rate limit from a permission error.
fn check_status(status: StatusCode, rate_limit: &RateLimit) -> Result<(), GitHubError> {
    match status {
        StatusCode::UNAUTHORIZED => Err(GitHubError::Unauthorized),
        StatusCode::TOO_MANY_REQUESTS => Err(rate_limit.error()),
        StatusCode::FORBIDDEN if rate_limit.indicated() => Err(rate_limit.error()),
        StatusCode::FORBIDDEN => Ok(()),
        status if !status.is_success() => Err(GitHubError::Http(status)),
        _ => Ok(()),
    }
}

fn forbidden(body: &[u8], rate_limit: &RateLimit) -> GitHubError {
    match serde_json::from_slice::<Response>(body) {
        Ok(response) if response.is_rate_limit() => rate_limit.error(),
        _ => GitHubError::Http(StatusCode::FORBIDDEN),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a, V> {
    query: &'static str,
    operation_name: &'a str,
    variables: V,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchVariables<'a> {
    pub query: &'a str,
    pub cursor: Option<&'a str>,
    pub login: &'a str,
    pub include_threads: bool,
}

#[derive(Serialize)]
pub struct ThreadVariables<'a> {
    pub id: &'a str,
    pub cursor: &'a str,
}

#[derive(Deserialize)]
pub struct SearchData {
    pub search: SearchConnection,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchConnection {
    pub issue_count: u32,
    #[serde(flatten)]
    pub page: Page<PullRequestNode>,
}

#[derive(Deserialize)]
pub struct ThreadData {
    pub node: Option<ThreadNode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadNode {
    pub review_threads: Page<ReviewThread>,
}

#[derive(Deserialize)]
struct Response {
    data: Option<Box<RawValue>>,
    #[serde(default)]
    errors: Vec<GraphQlError>,
    message: Option<String>,
}

#[derive(Deserialize)]
struct GraphQlError {
    message: String,
    #[serde(rename = "type")]
    kind: Option<String>,
    extensions: Option<ErrorExtensions>,
}

#[derive(Deserialize)]
struct ErrorExtensions {
    code: Option<String>,
}

impl GraphQlError {
    fn is_rate_limit(&self) -> bool {
        self.kind.as_deref() == Some("RATE_LIMITED")
            || self
                .extensions
                .as_ref()
                .and_then(|extensions| extensions.code.as_deref())
                == Some("RATE_LIMITED")
            || is_rate_limit_message(&self.message)
    }
}

impl Response {
    fn is_rate_limit(&self) -> bool {
        self.message.as_deref().is_some_and(is_rate_limit_message)
            || self.errors.iter().any(GraphQlError::is_rate_limit)
    }
}

fn is_rate_limit_message(message: &str) -> bool {
    message
        .as_bytes()
        .windows(10)
        .any(|window| window.eq_ignore_ascii_case(b"rate limit"))
}

struct RateLimit {
    exhausted: bool,
    retry_after: Option<Duration>,
    resets_at: Option<Timestamp>,
}

impl RateLimit {
    fn from_headers(headers: &HeaderMap) -> Self {
        let value = |name| headers.get(name).and_then(|value| value.to_str().ok());
        Self {
            exhausted: value("x-ratelimit-remaining") == Some("0"),
            retry_after: value(RETRY_AFTER.as_str())
                .and_then(|value| value.parse().ok())
                .map(Duration::from_secs),
            resets_at: value("x-ratelimit-reset")
                .and_then(|value| value.parse().ok())
                .and_then(|seconds| Timestamp::from_second(seconds).ok()),
        }
    }

    const fn indicated(&self) -> bool {
        self.exhausted || self.retry_after.is_some()
    }

    const fn error(&self) -> GitHubError {
        GitHubError::RateLimited {
            retry_after: self.retry_after,
            resets_at: self.resets_at,
        }
    }
}
