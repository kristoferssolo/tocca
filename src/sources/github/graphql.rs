use crate::sources::github::{
    GitHubError,
    model::{Page, PullRequestNode, ReviewThread},
};
use jiff::Timestamp;
use reqwest::{
    Client, StatusCode, Url,
    header::{AUTHORIZATION, HeaderMap, HeaderValue, RETRY_AFTER},
    redirect,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::time::Duration;

const QUERY: &str = include_str!("pull_requests.graphql");

pub struct GraphQlClient {
    http: Client,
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
        let mut endpoint = Url::parse(api_base).map_err(|_| GitHubError::InvalidApiBase)?;
        if !matches!(endpoint.scheme(), "http" | "https")
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
        {
            return Err(GitHubError::InvalidApiBase);
        }
        endpoint
            .path_segments_mut()
            .map_err(|()| GitHubError::InvalidApiBase)?
            .pop_if_empty()
            .push("graphql");

        let mut authorization = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| GitHubError::InvalidToken)?;
        authorization.set_sensitive(true);

        Ok(Self {
            http,
            endpoint,
            authorization,
        })
    }

    pub async fn post<T: DeserializeOwned>(
        &self,
        operation_name: &str,
        variables: impl Serialize,
    ) -> Result<T, GitHubError> {
        let response = self
            .http
            .post(self.endpoint.clone())
            .header(AUTHORIZATION, self.authorization.clone())
            .json(&Request {
                query: QUERY,
                operation_name,
                variables,
            })
            .send()
            .await?;
        let status = response.status();
        let rate_limit = RateLimit::from_headers(response.headers());
        match status {
            StatusCode::UNAUTHORIZED => return Err(GitHubError::Unauthorized),
            StatusCode::TOO_MANY_REQUESTS => return Err(rate_limit.error()),
            StatusCode::FORBIDDEN if rate_limit.indicated() => return Err(rate_limit.error()),
            StatusCode::FORBIDDEN => {}
            status if !status.is_success() => return Err(GitHubError::Http(status)),
            _ => {}
        }

        let body = response.bytes().await?;
        let decoded = serde_json::from_slice::<Response>(&body);
        if status == StatusCode::FORBIDDEN {
            return Err(match decoded {
                Ok(response) if response.is_rate_limit() => rate_limit.error(),
                _ => GitHubError::Http(status),
            });
        }

        let response = decoded?;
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
        Ok(serde_json::from_value(data)?)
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
    data: Option<Value>,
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
    message.to_ascii_lowercase().contains("rate limit")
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

    const fn error(self) -> GitHubError {
        GitHubError::RateLimited {
            retry_after: self.retry_after,
            resets_at: self.resets_at,
        }
    }
}
