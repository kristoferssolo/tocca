#[cfg(feature = "github")]
use std::fmt;

#[cfg(any(feature = "jira", feature = "github"))]
use crate::domain::Context;
#[cfg(feature = "jira")]
use crate::domain::TicketKey;
#[cfg(feature = "github")]
use crate::sources::github::{GitHubClient, GitHubError};
#[cfg(feature = "jira")]
use crate::sources::jira::JiraClient;
#[cfg(any(feature = "jira", feature = "github"))]
use crate::store::Source;
#[cfg(any(feature = "jira", feature = "github"))]
use crate::sync::error::SourceError;
#[cfg(feature = "jira")]
use crate::sync::source::TicketTransitioner;
#[cfg(any(feature = "jira", feature = "github"))]
use crate::sync::source::{ContextSource, SourceFetch};

/// Default lookback window in days for recently completed Jira tickets
#[cfg(feature = "jira")]
pub const DEFAULT_JIRA_DONE_WITHIN_DAYS: u32 = 14;

/// Default lookback window in days for recently merged GitHub pull requests
#[cfg(feature = "github")]
pub const DEFAULT_GITHUB_MERGED_WITHIN_DAYS: u32 = 7;

/// Adapter bridging [`JiraClient`] into [`ContextSource`] and [`TicketTransitioner`]
#[cfg(feature = "jira")]
#[derive(Debug)]
pub struct JiraSource {
    client: JiraClient,
    done_within_days: u32,
}

#[cfg(feature = "jira")]
impl JiraSource {
    /// Wrap a [`JiraClient`] with an explicit lookback window for done tickets
    #[must_use]
    pub const fn new(client: JiraClient, done_within_days: u32) -> Self {
        Self {
            client,
            done_within_days,
        }
    }

    /// Wrap a [`JiraClient`] using [`DEFAULT_JIRA_DONE_WITHIN_DAYS`]
    #[must_use]
    pub const fn with_default_lookback(client: JiraClient) -> Self {
        Self::new(client, DEFAULT_JIRA_DONE_WITHIN_DAYS)
    }
}

#[cfg(feature = "jira")]
impl ContextSource for JiraSource {
    fn source(&self) -> Source {
        Source::Jira
    }

    async fn fetch(&self) -> std::result::Result<SourceFetch, SourceError> {
        let tickets = self.client.assigned_tickets(self.done_within_days).await?;
        let contexts = tickets.into_iter().map(Context::Ticket).collect();
        Ok(SourceFetch::contexts(contexts))
    }
}

#[cfg(feature = "jira")]
impl TicketTransitioner for JiraSource {
    async fn transition_ticket(
        &self,
        key: &TicketKey,
        to_status: &str,
    ) -> std::result::Result<(), SourceError> {
        self.client.transition(key, to_status).await?;
        Ok(())
    }
}

/// Owned configuration for [`GitHubSource`]
#[cfg(feature = "github")]
#[derive(Clone)]
pub struct GitHubSourceConfig {
    pub token: String,
    pub api_base: String,
    pub organization: String,
    pub login: String,
    pub ticket_projects: Vec<String>,
    pub merged_within_days: u32,
}

#[cfg(feature = "github")]
impl fmt::Debug for GitHubSourceConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GitHubSourceConfig")
            .field("api_base", &self.api_base)
            .field("organization", &self.organization)
            .field("login", &self.login)
            .field("ticket_projects", &self.ticket_projects)
            .field("merged_within_days", &self.merged_within_days)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "github")]
enum GitHubBackend {
    Owned(GitHubSourceConfig),
    StaticClient {
        client: GitHubClient<'static>,
        merged_within_days: u32,
    },
}

/// Adapter bridging [`GitHubClient`] into [`ContextSource`]
///
/// [`GitHubClient`] borrows its organization, login, and project prefix slices.
/// [`GitHubSource::new`] accepts owned runtime configuration, validates it up
/// front, and constructs a client borrowing from the owned config on each
/// fetch. [`GitHubSource::from_client`] reuses a `'static` client directly.
#[cfg(feature = "github")]
pub struct GitHubSource {
    backend: GitHubBackend,
}

#[cfg(feature = "github")]
impl GitHubSource {
    /// Validate `config` and build an owned GitHub source adapter
    ///
    /// # Errors
    ///
    /// Returns [`GitHubError`] if the API base URL, token, organization, or
    /// login is invalid.
    pub fn new(config: GitHubSourceConfig) -> std::result::Result<Self, GitHubError> {
        let project_refs: Vec<&str> = config.ticket_projects.iter().map(String::as_str).collect();
        let _validated = GitHubClient::new(
            &config.token,
            &config.api_base,
            &config.organization,
            &config.login,
            &project_refs,
        )?;
        Ok(Self {
            backend: GitHubBackend::Owned(config),
        })
    }

    /// Wrap an existing `'static` [`GitHubClient`] directly
    #[must_use]
    pub const fn from_client(client: GitHubClient<'static>, merged_within_days: u32) -> Self {
        Self {
            backend: GitHubBackend::StaticClient {
                client,
                merged_within_days,
            },
        }
    }
}

#[cfg(feature = "github")]
impl fmt::Debug for GitHubSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.backend {
            GitHubBackend::Owned(config) => formatter
                .debug_struct("GitHubSource")
                .field("config", config)
                .finish(),
            GitHubBackend::StaticClient {
                merged_within_days, ..
            } => formatter
                .debug_struct("GitHubSource")
                .field("merged_within_days", merged_within_days)
                .finish_non_exhaustive(),
        }
    }
}

#[cfg(feature = "github")]
impl ContextSource for GitHubSource {
    fn source(&self) -> Source {
        Source::GitHub
    }

    async fn fetch(&self) -> std::result::Result<SourceFetch, SourceError> {
        let pull_requests = match &self.backend {
            GitHubBackend::Owned(config) => {
                let project_refs: Vec<&str> =
                    config.ticket_projects.iter().map(String::as_str).collect();
                let client = GitHubClient::new(
                    &config.token,
                    &config.api_base,
                    &config.organization,
                    &config.login,
                    &project_refs,
                )?;
                client
                    .fetch_pull_requests(config.merged_within_days)
                    .await?
            }
            GitHubBackend::StaticClient {
                client,
                merged_within_days,
            } => client.fetch_pull_requests(*merged_within_days).await?,
        };
        let contexts = pull_requests
            .into_iter()
            .map(Context::PullRequest)
            .collect();
        Ok(SourceFetch::contexts(contexts))
    }
}

#[cfg(all(test, feature = "jira", feature = "github"))]
mod tests {
    use std::time::Duration;

    use claims::{assert_err, assert_ok, assert_some, assert_some_eq};
    use reqwest::Url;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    #[tokio::test]
    async fn jira_source_fetches_tickets_and_transitions_issues() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/rest/api/3/search/jql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "issues": [
                    {
                        "key": "DEMO-42",
                        "fields": {
                            "summary": "Ship sync service",
                            "status": {
                                "name": "In Progress",
                                "statusCategory": { "key": "indeterminate" }
                            },
                            "updated": "2026-12-11T09:00:00.000+0000"
                        }
                    }
                ]
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/rest/api/3/issue/DEMO-42/transitions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "transitions": [
                    { "id": "31", "to": { "name": "In review" } }
                ]
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/rest/api/3/issue/DEMO-42/transitions"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;

        let site = assert_ok!(Url::parse(&server.uri()));
        let client = assert_ok!(JiraClient::new(&site, "dev@example.com", "secret"));
        let source = JiraSource::with_default_lookback(client);

        let fetched = assert_ok!(source.fetch().await);
        assert_eq!(fetched.contexts.len(), 1);
        assert_eq!(fetched.shared_prs, Vec::new());

        let key = assert_some!(TicketKey::parse("DEMO-42"));
        assert_ok!(source.transition_ticket(&key, "In review").await);
    }

    #[tokio::test]
    async fn github_source_validates_config_and_propagates_rate_limit_hints() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "42"))
            .expect(1)
            .mount(&server)
            .await;

        let source = assert_ok!(GitHubSource::new(GitHubSourceConfig {
            token: "test-token".to_owned(),
            api_base: server.uri(),
            organization: "acme".to_owned(),
            login: "dev".to_owned(),
            ticket_projects: vec!["OPS".to_owned()],
            merged_within_days: DEFAULT_GITHUB_MERGED_WITHIN_DAYS,
        }));

        let err = assert_err!(source.fetch().await);
        assert_some_eq!(err.retry_after(), Duration::from_secs(42));
    }
}
