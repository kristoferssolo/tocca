use crate::{
    domain::{Context, LinkType, ReviewerChange, ReviewerOptions, Ticket, TicketKey},
    sources::{github::GitHubClient, jira::JiraClient},
    store::Source,
    sync::source::{
        ContextSource, DraftFinisher, ReviewRequester, SourceFetch, SourceFuture, TicketFetcher,
        TicketLinker, TicketTransitioner,
    },
};
use std::fmt;

/// Adapter bridging [`JiraClient`] into [`ContextSource`], [`TicketTransitioner`],
/// and [`TicketLinker`]
#[derive(Debug)]
pub struct JiraSource {
    client: JiraClient,
    done_within_days: u32,
}

impl JiraSource {
    /// Wrap a [`JiraClient`] with an explicit lookback window for done tickets
    #[must_use]
    pub const fn new(client: JiraClient, done_within_days: u32) -> Self {
        Self {
            client,
            done_within_days,
        }
    }
}

impl ContextSource for JiraSource {
    fn source(&self) -> Source {
        Source::Jira
    }

    fn fetch(&self) -> SourceFuture<'_, SourceFetch> {
        Box::pin(async move {
            let tickets = self.client.assigned_tickets(self.done_within_days).await?;
            let contexts = tickets.into_iter().map(Context::Ticket).collect();
            Ok(SourceFetch::contexts(contexts))
        })
    }
}

impl TicketTransitioner for JiraSource {
    fn transition_ticket<'a>(
        &'a self,
        key: &'a TicketKey,
        to_status: &'a str,
    ) -> SourceFuture<'a, ()> {
        Box::pin(async move { Ok(self.client.transition(key, to_status).await?) })
    }
}

impl TicketFetcher for JiraSource {
    fn fetch_tickets<'a>(&'a self, keys: &'a [TicketKey]) -> SourceFuture<'a, Vec<Ticket>> {
        Box::pin(async move { Ok(self.client.tickets(keys).await?) })
    }
}

impl TicketLinker for JiraSource {
    fn link_types(&self) -> SourceFuture<'_, Vec<LinkType>> {
        Box::pin(async move { Ok(self.client.link_types().await?) })
    }

    fn link_tickets<'a>(
        &'a self,
        from: &'a TicketKey,
        to: &'a TicketKey,
        link_type: &'a str,
    ) -> SourceFuture<'a, ()> {
        Box::pin(async move { Ok(self.client.link(from, to, link_type).await?) })
    }

    fn set_parent<'a>(&'a self, key: &'a TicketKey, parent: &'a TicketKey) -> SourceFuture<'a, ()> {
        Box::pin(async move { Ok(self.client.set_parent(key, parent).await?) })
    }
}

/// Adapter bridging [`GitHubClient`] into [`ContextSource`] and [`DraftFinisher`]
pub struct GitHubSource {
    client: GitHubClient,
    merged_within_days: u32,
}

impl GitHubSource {
    /// Wrap a [`GitHubClient`] with a lookback window for merged pull requests
    #[must_use]
    pub const fn new(client: GitHubClient, merged_within_days: u32) -> Self {
        Self {
            client,
            merged_within_days,
        }
    }
}

impl fmt::Debug for GitHubSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GitHubSource")
            .field("merged_within_days", &self.merged_within_days)
            .finish_non_exhaustive()
    }
}

impl ContextSource for GitHubSource {
    fn source(&self) -> Source {
        Source::GitHub
    }

    fn fetch(&self) -> SourceFuture<'_, SourceFetch> {
        Box::pin(async move {
            let pull_requests = self
                .client
                .fetch_pull_requests(self.merged_within_days)
                .await?;
            let contexts = pull_requests
                .into_iter()
                .map(Context::PullRequest)
                .collect();
            Ok(SourceFetch::contexts(contexts))
        })
    }
}

impl DraftFinisher for GitHubSource {
    fn mark_ready<'a>(&'a self, repo: &'a str, number: u64) -> SourceFuture<'a, ()> {
        Box::pin(async move { Ok(self.client.mark_ready(repo, number).await?) })
    }
}

impl ReviewRequester for GitHubSource {
    fn reviewer_options<'a>(&'a self, repo: &'a str) -> SourceFuture<'a, ReviewerOptions> {
        Box::pin(async move { Ok(self.client.reviewer_options(repo).await?) })
    }

    fn change_reviewers<'a>(
        &'a self,
        repo: &'a str,
        number: u64,
        change: &'a ReviewerChange,
    ) -> SourceFuture<'a, ()> {
        Box::pin(async move { Ok(self.client.change_reviewers(repo, number, change).await?) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::http_client;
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
        let http = assert_ok!(http_client());
        let client = JiraClient::new(http, &site, "dev@example.com", "secret");
        let source = JiraSource::new(client, 14);

        let fetched = assert_ok!(source.fetch().await);
        assert_eq!(fetched.contexts.len(), 1);
        assert_eq!(fetched.shared_prs, Vec::new());

        let key = assert_some!(TicketKey::parse("DEMO-42"));
        assert_ok!(source.transition_ticket(&key, "In review").await);
    }

    #[tokio::test]
    async fn github_source_propagates_rate_limit_hints() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "42"))
            .expect(1..=5)
            .mount(&server)
            .await;

        let client = assert_ok!(GitHubClient::new(
            assert_ok!(http_client()),
            "test-token",
            &assert_ok!(Url::parse(&server.uri())),
            "acme".to_owned(),
            "dev".to_owned(),
            vec!["OPS".to_owned()],
        ));
        let source = GitHubSource::new(client, 7);

        let err = assert_err!(source.fetch().await);
        assert_some_eq!(err.retry_after(), Duration::from_secs(42));
    }
}
