use crate::{
    config::{Config, GitHubConfig, JiraConfig, SecretToken, SlackConfig},
    sources::{
        github::GitHubError,
        jira::JiraClient,
        slack::{SlackClient, SlackSource},
    },
    sync::{GitHubSource, GitHubSourceConfig, JiraSource},
};
use dioxus::logger::tracing::warn;
use reqwest::Client;
use std::time::Duration;

pub(super) fn jira_source(http: Client, config: &JiraConfig, token: &SecretToken) -> JiraSource {
    JiraSource::new(jira_client(http, config, token), config.done_within_days)
}

pub(super) fn jira_client(http: Client, config: &JiraConfig, token: &SecretToken) -> JiraClient {
    JiraClient::with_http_client(
        http,
        &config.site_url,
        &config.account_email,
        token.expose_secret(),
    )
}

pub(super) fn github_source(
    http: Client,
    config: &Config,
    token: &SecretToken,
) -> Result<GitHubSource, GitHubError> {
    let GitHubConfig {
        api_base,
        organization,
        login,
        merged_within_days,
    } = &config.github;
    GitHubSource::with_http_client(
        http,
        GitHubSourceConfig {
            token: token.expose_secret().to_owned(),
            api_base: api_base.to_string(),
            organization: organization.clone(),
            login: login.clone(),
            ticket_projects: config.jira.project_prefixes.clone(),
            merged_within_days: *merged_within_days,
            staging_workflow: config.staging_workflow.clone(),
        },
    )
    .inspect_err(|error| {
        warn!(
            failure = %error.failure_kind(),
            "Could not set up GitHub; it will not sync"
        );
    })
}

pub(super) fn slack_source(http: Client, config: &Config, token: &SecretToken) -> SlackSource {
    let SlackConfig {
        api_base,
        user_id,
        review_channel_id,
        lookback_days,
        excluded_channels,
    } = &config.slack;
    let lookback = Duration::from_hours(u64::from(*lookback_days).saturating_mul(24));
    let client = SlackClient::with_http_client(
        http,
        api_base,
        token.expose_secret(),
        user_id.clone(),
        config.jira.project_prefixes.clone(),
        lookback,
    )
    .excluding(excluded_channels.clone());
    SlackSource::new(client, review_channel_id.clone())
}
