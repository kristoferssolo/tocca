#[cfg(any(feature = "jira", feature = "github"))]
use crate::domain::Context;
#[cfg(feature = "jira")]
use crate::domain::{LinkType, Ticket, TicketKey};
#[cfg(feature = "github")]
use crate::sources::github::{GitHubClient, GitHubError};
#[cfg(feature = "jira")]
use crate::sources::jira::JiraClient;
#[cfg(any(feature = "jira", feature = "github"))]
use crate::store::Source;
#[cfg(any(feature = "jira", feature = "github"))]
use crate::sync::error::SourceError;
#[cfg(any(feature = "jira", feature = "github"))]
use crate::sync::source::{ContextSource, SourceFetch};
#[cfg(feature = "jira")]
use crate::sync::source::{TicketFetcher, TicketLinker, TicketTransitioner};
#[cfg(feature = "github")]
use crate::{
    domain::{ReviewerChange, ReviewerOptions},
    sync::source::{DraftFinisher, ReviewRequester},
};
#[cfg(feature = "github")]
use reqwest::Client;
#[cfg(feature = "github")]
use std::fmt;

/// Default lookback window in days for recently completed Jira tickets
#[cfg(feature = "jira")]
pub const DEFAULT_JIRA_DONE_WITHIN_DAYS: u32 = 14;

/// Default lookback window in days for recently merged GitHub pull requests
#[cfg(feature = "github")]
pub const DEFAULT_GITHUB_MERGED_WITHIN_DAYS: u32 = 7;

/// Adapter bridging [`JiraClient`] into [`ContextSource`], [`TicketTransitioner`],
/// and [`TicketLinker`]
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

    async fn fetch(&self) -> Result<SourceFetch, SourceError> {
        let tickets = self.client.assigned_tickets(self.done_within_days).await?;
        let contexts = tickets.into_iter().map(Context::Ticket).collect();
        Ok(SourceFetch::contexts(contexts))
    }
}

#[cfg(feature = "jira")]
impl TicketTransitioner for JiraSource {
    async fn transition_ticket(&self, key: &TicketKey, to_status: &str) -> Result<(), SourceError> {
        self.client.transition(key, to_status).await?;
        Ok(())
    }
}

#[cfg(feature = "jira")]
impl TicketFetcher for JiraSource {
    async fn fetch_tickets(&self, keys: &[TicketKey]) -> Result<Vec<Ticket>, SourceError> {
        Ok(self.client.tickets(keys).await?)
    }
}

#[cfg(feature = "jira")]
impl TicketLinker for JiraSource {
    async fn link_types(&self) -> Result<Vec<LinkType>, SourceError> {
        Ok(self.client.link_types().await?)
    }

    async fn link_tickets(
        &self,
        from: &TicketKey,
        to: &TicketKey,
        link_type: &str,
    ) -> Result<(), SourceError> {
        self.client.link(from, to, link_type).await?;
        Ok(())
    }

    async fn set_parent(&self, key: &TicketKey, parent: &TicketKey) -> Result<(), SourceError> {
        self.client.set_parent(key, parent).await?;
        Ok(())
    }
}

/// Owned configuration for [`GitHubSource`]
#[cfg(feature = "github")]
#[derive(Clone)]
pub struct GitHubSourceConfig {
    /// Bearer token for the GitHub API
    pub token: String,
    /// API base URL to which the client appends `/graphql`
    pub api_base: String,
    /// Organization used to scope pull request searches
    pub organization: String,
    /// GitHub login used to identify authored and reviewed pull requests
    pub login: String,
    /// Jira project prefixes to recognize in pull request branches and titles
    pub ticket_projects: Vec<String>,
    /// Lookback window for merged pull requests
    pub merged_within_days: u32,
    /// Workflow file whose successful push runs mark merged pull requests as
    /// on staging, such as `main.yml`
    pub staging_workflow: Option<String>,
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

/// Adapter bridging [`GitHubClient`] into [`ContextSource`] and [`DraftFinisher`]
#[cfg(feature = "github")]
pub struct GitHubSource {
    client: GitHubClient,
    merged_within_days: u32,
}

#[cfg(feature = "github")]
impl GitHubSource {
    /// Validate `config` and build an owned GitHub source adapter
    ///
    /// # Errors
    ///
    /// Returns [`GitHubError`] if the API base URL, token, organization, or
    /// login is invalid.
    pub fn new(config: GitHubSourceConfig) -> Result<Self, GitHubError> {
        let client = GitHubClient::from_owned_config(
            &config.token,
            &config.api_base,
            config.organization,
            config.login,
            config.ticket_projects,
        )?
        .with_staging_workflow(config.staging_workflow);
        Ok(Self::from_client(client, config.merged_within_days))
    }

    /// Validate `config` and build an owned GitHub source adapter reusing `http`
    ///
    /// # Errors
    ///
    /// Returns [`GitHubError`] if the API base URL, token, organization, or
    /// login is invalid.
    pub fn with_http_client(http: Client, config: GitHubSourceConfig) -> Result<Self, GitHubError> {
        let client = GitHubClient::from_owned_config_with_http_client(
            http,
            &config.token,
            &config.api_base,
            config.organization,
            config.login,
            config.ticket_projects,
        )?
        .with_staging_workflow(config.staging_workflow);
        Ok(Self::from_client(client, config.merged_within_days))
    }

    /// Wrap an existing [`GitHubClient`] with a lookback window for merged pull requests
    #[must_use]
    pub const fn from_client(client: GitHubClient, merged_within_days: u32) -> Self {
        Self {
            client,
            merged_within_days,
        }
    }
}

#[cfg(feature = "github")]
impl fmt::Debug for GitHubSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GitHubSource")
            .field("merged_within_days", &self.merged_within_days)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "github")]
impl ContextSource for GitHubSource {
    fn source(&self) -> Source {
        Source::GitHub
    }

    async fn fetch(&self) -> Result<SourceFetch, SourceError> {
        let pull_requests = self
            .client
            .fetch_pull_requests(self.merged_within_days)
            .await?;
        let contexts = pull_requests
            .into_iter()
            .map(Context::PullRequest)
            .collect();
        Ok(SourceFetch::contexts(contexts))
    }
}

#[cfg(feature = "github")]
impl DraftFinisher for GitHubSource {
    async fn mark_ready(&self, repo: &str, number: u64) -> Result<(), SourceError> {
        self.client.mark_ready(repo, number).await?;
        Ok(())
    }
}

#[cfg(feature = "github")]
impl ReviewRequester for GitHubSource {
    async fn reviewer_options(&self, repo: &str) -> Result<ReviewerOptions, SourceError> {
        Ok(self.client.reviewer_options(repo).await?)
    }

    async fn change_reviewers(
        &self,
        repo: &str,
        number: u64,
        change: &ReviewerChange,
    ) -> Result<(), SourceError> {
        self.client.change_reviewers(repo, number, change).await?;
        Ok(())
    }
}

#[cfg(all(test, feature = "jira", feature = "github"))]
mod tests {
    use super::*;
    use claims::{assert_err, assert_ok, assert_some, assert_some_eq};
    use reqwest::Url;
    use serde_json::json;
    use std::time::Duration;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };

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
            .expect(1..=5)
            .mount(&server)
            .await;

        let source = assert_ok!(GitHubSource::new(GitHubSourceConfig {
            token: "test-token".to_owned(),
            api_base: server.uri(),
            organization: "acme".to_owned(),
            login: "dev".to_owned(),
            ticket_projects: vec!["OPS".to_owned()],
            merged_within_days: DEFAULT_GITHUB_MERGED_WITHIN_DAYS,
            staging_workflow: None,
        }));

        let err = assert_err!(source.fetch().await);
        assert_some_eq!(err.retry_after(), Duration::from_secs(42));
    }
}
