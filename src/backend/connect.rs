use std::env;
use std::io;
use std::time::Duration;

use crate::backend::{Backend, FIXTURES_VAR, Live};
use crate::config::{
    Config, ConfigError, GitHubConfig, JiraConfig, SecretError, SecretStore, SecretToken,
    SlackConfig, TokenKind,
};
use crate::sources::github::GitHubError;
use crate::sources::jira::{JiraClient, JiraError};
use crate::sources::slack::{SlackClient, SlackError, SlackSource};
use crate::store::Store;
use crate::sync::{GitHubSource, GitHubSourceConfig, JiraSource, PollConfig, SyncService};

/// Loads the config and Keychain, connects, and starts polling
pub async fn start() -> Backend {
    if cfg!(debug_assertions) && env::var_os(FIXTURES_VAR).is_some() {
        return Backend::Fixtures;
    }
    let config = match Config::load(None) {
        Ok(config) => config,
        Err(error) => {
            return Backend::Unavailable {
                setup: vec![config_problem(&error)],
            };
        }
    };
    let poll = PollConfig::new(config.poll_interval);
    connect(config, read_keychain()).await.start_polling(poll)
}

#[cfg(target_os = "macos")]
fn read_keychain() -> Tokens {
    match crate::config::LoginKeychain::open() {
        Ok(keychain) => Tokens::read(&keychain),
        Err(error) => Tokens::unavailable(&error.to_string()),
    }
}

#[cfg(not(target_os = "macos"))]
fn read_keychain() -> Tokens {
    Tokens::unavailable("tokens are stored in the macOS login Keychain")
}

/// A setup message for a config file that could not be loaded
fn config_problem(error: &ConfigError) -> String {
    match error {
        ConfigError::Read { path, source } if source.kind() == io::ErrorKind::NotFound => {
            format!(
                "No config file at {}. Copy config.example.toml there and fill it in",
                path.display()
            )
        }
        ConfigError::Read { source, .. } => format!("{error}: {source}"),
        _ => error.to_string(),
    }
}

/// Source tokens read from a [`SecretStore`], and why any are missing
///
/// Tokens are read before anything awaits, so the store itself never has to
/// cross threads.
#[derive(Debug, Default)]
pub struct Tokens {
    jira: Option<SecretToken>,
    github: Option<SecretToken>,
    slack: Option<SecretToken>,
    problems: Vec<String>,
}

impl Tokens {
    /// Reads each source's token; a missing or invalid one becomes a problem
    #[must_use]
    pub fn read(store: &dyn SecretStore) -> Self {
        let mut problems = Vec::new();
        let mut read = |kind| {
            store
                .read(kind)
                .map_err(|error: SecretError| problems.push(capitalize(&error.to_string())))
                .ok()
        };
        let jira = read(TokenKind::Jira);
        let github = read(TokenKind::GitHub);
        let slack = read(TokenKind::Slack);
        Self {
            jira,
            github,
            slack,
            problems,
        }
    }

    /// No tokens, because the store itself could not be opened
    #[must_use]
    pub fn unavailable(reason: &str) -> Self {
        Self {
            problems: vec![capitalize(reason)],
            ..Self::default()
        }
    }
}

/// Opens the store and builds the sync service for every source with a token
///
/// Never fails: problems become setup messages, and only a store that cannot
/// be opened or loaded leaves the backend [`Backend::Unavailable`]. Polling is
/// not started here.
pub async fn connect(config: Config, tokens: Tokens) -> Backend {
    let Tokens {
        jira,
        github,
        slack,
        mut problems,
    } = tokens;
    let store = match Store::open(&config.database_path).await {
        Ok(store) => store,
        Err(error) => {
            problems.push(format!(
                "Could not open the database at {}: {error}",
                config.database_path.display()
            ));
            return Backend::Unavailable { setup: problems };
        }
    };
    let mut builder = SyncService::builder(store)
        .jira_projects(config.jira.project_prefixes.iter().cloned())
        .workflow(config.workflow.clone());
    if let Some(token) = jira {
        match jira_source(&config.jira, &token) {
            Ok(source) => builder = builder.with_jira(source),
            Err(error) => problems.push(format!("Could not set up Jira: {error}")),
        }
    }
    if let Some(token) = github {
        match github_source(&config, &token) {
            Ok(source) => builder = builder.with_github(source),
            Err(error) => problems.push(format!("Could not set up GitHub: {error}")),
        }
    }
    if let Some(token) = slack {
        match slack_source(&config, &token) {
            Ok(source) => builder = builder.with_slack_action_source(source),
            Err(error) => problems.push(format!("Could not set up Slack: {error}")),
        }
    }
    match builder.build().await {
        Ok(service) => Backend::Live(Live {
            service,
            setup: problems,
            standup: config.standup,
            polling: None,
        }),
        Err(error) => {
            problems.push(format!("Could not load the inbox: {error}"));
            Backend::Unavailable { setup: problems }
        }
    }
}

fn jira_source(config: &JiraConfig, token: &SecretToken) -> Result<JiraSource, JiraError> {
    let client = JiraClient::new(
        &config.site_url,
        &config.account_email,
        token.expose_secret(),
    )?;
    Ok(JiraSource::new(client, config.done_within_days))
}

fn github_source(config: &Config, token: &SecretToken) -> Result<GitHubSource, GitHubError> {
    let GitHubConfig {
        api_base,
        organization,
        login,
        merged_within_days,
    } = &config.github;
    GitHubSource::new(GitHubSourceConfig {
        token: token.expose_secret().to_owned(),
        api_base: api_base.to_string(),
        organization: organization.clone(),
        login: login.clone(),
        ticket_projects: config.jira.project_prefixes.clone(),
        merged_within_days: *merged_within_days,
    })
}

fn slack_source(config: &Config, token: &SecretToken) -> Result<SlackSource, SlackError> {
    let SlackConfig {
        api_base,
        user_id,
        review_channel_id,
        lookback_days,
    } = &config.slack;
    let lookback = Duration::from_hours(u64::from(*lookback_days).saturating_mul(24));
    let client = SlackClient::new(
        api_base,
        token.expose_secret(),
        user_id.clone(),
        config.jira.project_prefixes.clone(),
        lookback,
    )?;
    Ok(SlackSource::new(client, review_channel_id.clone()))
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

#[cfg(test)]
mod tests {
    use std::assert_matches;
    use std::collections::HashMap;
    use std::path::Path;

    use claims::{assert_err, assert_ok, assert_some};
    use rstest::{fixture, rstest};
    use tempfile::TempDir;

    use super::*;
    use crate::store::Source;

    struct MemorySecrets(HashMap<TokenKind, &'static str>);

    impl SecretStore for MemorySecrets {
        fn read(&self, kind: TokenKind) -> Result<SecretToken, SecretError> {
            let value = self.0.get(&kind).ok_or(SecretError::Missing { kind })?;
            SecretToken::new(kind, (*value).to_owned())
        }

        fn write(&self, _token: &SecretToken) -> Result<(), SecretError> {
            Ok(())
        }
    }

    #[fixture]
    fn temp() -> TempDir {
        assert_ok!(tempfile::tempdir())
    }

    fn config(database_path: &Path) -> Config {
        let example =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config/minimal.toml");
        let mut config = assert_ok!(Config::load(Some(&example)));
        database_path.clone_into(&mut config.database_path);
        config
    }

    fn secrets(tokens: &[(TokenKind, &'static str)]) -> MemorySecrets {
        MemorySecrets(tokens.iter().copied().collect())
    }

    fn live(backend: Backend) -> Live {
        let Backend::Live(live) = backend else {
            panic!("expected a live backend, got {backend:?}");
        };
        live
    }

    #[rstest]
    #[tokio::test]
    async fn missing_tokens_leave_their_sources_unconfigured(temp: TempDir) {
        let tokens = Tokens::read(&secrets(&[(TokenKind::GitHub, "github-fixture")]));
        let live = live(connect(config(&temp.path().join("tocca.sqlite3")), tokens).await);

        assert_eq!(live.service.configured_sources(), [Source::GitHub]);
        assert_eq!(
            live.setup,
            [
                "The jira token is missing. Run `tocca auth jira` to store it",
                "The slack token is missing. Run `tocca auth slack` to store it",
            ]
        );
    }

    #[rstest]
    #[tokio::test]
    async fn tokens_configure_every_source(temp: TempDir) {
        let tokens = Tokens::read(&secrets(&[
            (TokenKind::Jira, "jira-fixture"),
            (TokenKind::GitHub, "github-fixture"),
            (TokenKind::Slack, "xoxp-fixture"),
        ]));
        let live = live(connect(config(&temp.path().join("tocca.sqlite3")), tokens).await);

        let configured = live.service.configured_sources();
        assert!(configured.contains(&Source::Jira), "{configured:?}");
        assert!(configured.contains(&Source::GitHub), "{configured:?}");
        assert!(configured.contains(&Source::Slack), "{configured:?}");
        assert_eq!(live.setup, Vec::<String>::new());
    }

    #[rstest]
    #[tokio::test]
    async fn an_unreadable_keychain_still_opens_the_inbox(temp: TempDir) {
        let tokens = Tokens::unavailable("could not open the login Keychain");
        let live = live(connect(config(&temp.path().join("tocca.sqlite3")), tokens).await);

        assert_eq!(live.service.configured_sources(), []);
        assert_eq!(live.setup, ["Could not open the login Keychain"]);
    }

    #[rstest]
    #[tokio::test]
    async fn a_database_that_cannot_open_is_a_setup_problem(temp: TempDir) {
        let blocker = temp.path().join("file");
        assert_ok!(std::fs::write(&blocker, ""));
        let tokens = Tokens::read(&secrets(&[]));

        let backend = connect(config(&blocker.join("tocca.sqlite3")), tokens).await;

        assert_matches!(&backend, Backend::Unavailable { setup }
            if assert_some!(setup.last()).starts_with("Could not open the database at "));
    }

    #[test]
    fn a_missing_config_file_says_where_to_put_one() {
        let path = Path::new("/nonexistent/tocca/config.toml");
        let error = assert_err!(Config::load(Some(path)));
        assert_eq!(
            config_problem(&error),
            "No config file at /nonexistent/tocca/config.toml. Copy config.example.toml there and fill it in"
        );
    }
}
