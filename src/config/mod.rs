//! Local configuration and credentials for the server process

mod file;
mod form;
mod secrets;

#[cfg(target_os = "macos")]
pub use crate::config::secrets::LoginKeychain;
#[cfg(unix)]
pub use crate::config::secrets::authenticate;
pub use crate::config::{
    form::{ConfigFile, SaveError, field_error},
    secrets::{SecretError, SecretStore, SecretToken, TokenKind},
};
use crate::{config::file::FileConfig, engine::WorkflowConfig};
use jiff::{
    civil::{Time, Weekday},
    tz::TimeZone,
};
use std::{
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};
use thiserror::Error;
use url::Url;

/// Validated settings from a local TOML file
#[derive(Debug, Clone)]
pub struct Config {
    pub jira: JiraConfig,
    pub github: GitHubConfig,
    pub slack: SlackConfig,
    pub workflow: WorkflowConfig,
    /// GitHub Actions workflow file, such as `main.yml`, whose successful push
    /// runs on a repository's default branch mark merged code as on staging.
    /// `None` leaves staging untracked.
    pub staging_workflow: Option<String>,
    pub auto_settle: AutoSettleConfig,
    pub poll_interval: Duration,
    pub database_path: PathBuf,
    pub standup: StandupConfig,
    /// Names highlighted where a message mentions the user as `@name`: the
    /// configured `mention_names` followed by the GitHub login, without
    /// case-insensitive duplicates
    pub mention_names: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct JiraConfig {
    pub site_url: Url,
    pub account_email: String,
    pub project_prefixes: Vec<String>,
    pub done_within_days: u32,
}

#[derive(Debug, Clone)]
pub struct GitHubConfig {
    /// Base URL passed to the GitHub client, which appends /graphql
    pub api_base: Url,
    pub organization: String,
    pub login: String,
    pub merged_within_days: u32,
}

#[derive(Debug, Clone)]
pub struct SlackConfig {
    pub api_base: Url,
    pub user_id: String,
    pub review_channel_id: String,
    pub lookback_days: u32,
}

/// When threads settle without the user marking them
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoSettleConfig {
    /// Settle a thread when its pull request merges
    pub on_merge: bool,
}

impl Default for AutoSettleConfig {
    fn default() -> Self {
        Self { on_merge: true }
    }
}

#[derive(Debug, Clone)]
pub struct StandupConfig {
    pub weekdays: Vec<Weekday>,
    pub local_time: Time,
    pub time_zone: TimeZone,
    pub claude_path: PathBuf,
    pub model: String,
}

/// Why a configuration file could not be loaded
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("could not find the home directory to resolve {setting}")]
    HomeDirectory { setting: &'static str },
    #[error("could not read config file {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{path}: invalid TOML near line {line}")]
    Syntax { path: PathBuf, line: usize },
    #[error("{path}: {field}: {reason}")]
    Field {
        path: PathBuf,
        field: String,
        reason: &'static str,
    },
}

/// Names another config file in place of ~/.config/tocca/config.toml
pub const CONFIG_VAR: &str = "TOCCA_CONFIG";

impl Config {
    /// Returns the config path: [`CONFIG_VAR`] when set, otherwise
    /// ~/.config/tocca/config.toml
    ///
    /// # Errors
    /// Returns [`ConfigError::HomeDirectory`] if the home directory is unavailable.
    pub fn default_path() -> Result<PathBuf, ConfigError> {
        config_path(env::var_os(CONFIG_VAR))
    }

    /// Loads a caller-supplied path, or the standard config path for None
    ///
    /// # Errors
    /// Returns a [`ConfigError`] if the file cannot be located, read, or validated.
    pub fn load(path: Option<&Path>) -> Result<Self, ConfigError> {
        let default_path;
        let path = if let Some(path) = path {
            path
        } else {
            default_path = Self::default_path()?;
            &default_path
        };
        let input = fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;
        FileConfig::parse(path, &input)?.validate(path)
    }
}

fn home_dir(setting: &'static str) -> Result<PathBuf, ConfigError> {
    env::home_dir().ok_or(ConfigError::HomeDirectory { setting })
}

/// The config file `requested` names, as [`CONFIG_VAR`] does, or
/// ~/.config/tocca/config.toml
fn config_path(requested: Option<OsString>) -> Result<PathBuf, ConfigError> {
    match requested.filter(|path| !path.is_empty()) {
        Some(path) => Ok(PathBuf::from(path)),
        None => Ok(home_dir("the config file")?.join(".config/tocca/config.toml")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_err, assert_ok, assert_some};
    use rstest::{fixture, rstest};
    use std::assert_matches;

    #[fixture]
    fn fixture_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config")
    }

    #[rstest]
    #[case::full("full.toml", verify_full)]
    #[case::minimal("minimal.toml", verify_defaults)]
    fn loads_valid_config(
        fixture_dir: PathBuf,
        #[case] name: &str,
        #[case] verify: fn(&Config, &Path),
    ) {
        verify(
            &assert_ok!(Config::load(Some(&fixture_dir.join(name)))),
            &fixture_dir,
        );
    }

    fn verify_full(config: &Config, fixture_dir: &Path) {
        assert_eq!(config.jira.site_url.as_str(), "https://jira.example.test/");
        assert_eq!(config.jira.account_email, "reader@example.test");
        assert_eq!(config.jira.project_prefixes, ["DEMO2", "OPS"]);
        assert_eq!(config.jira.done_within_days, 21);
        assert_eq!(
            config.github.api_base.as_str(),
            "https://forge.example.test/api"
        );
        assert_eq!(config.github.organization, "example-engineering");
        assert_eq!(config.github.login, "example_reader");
        assert_eq!(config.github.merged_within_days, 10);
        assert_eq!(
            config.slack.api_base.as_str(),
            "https://chat.example.test/api"
        );
        assert_eq!(config.slack.user_id, "W9876543210");
        assert_eq!(config.slack.review_channel_id, "G0123456789");
        assert_eq!(config.slack.lookback_days, 2);
        assert_eq!(config.workflow.review_status, "Peer review");
        assert_eq!(config.workflow.after_merge_status, "Verify");
        assert_eq!(config.staging_workflow.as_deref(), Some("main.yml"));
        assert_eq!(config.auto_settle, AutoSettleConfig { on_merge: false });
        assert_eq!(config.poll_interval, Duration::from_secs(45));
        assert_eq!(
            config.database_path,
            fixture_dir.join("state/review.sqlite3")
        );
        assert_eq!(
            config.standup.weekdays,
            [Weekday::Monday, Weekday::Wednesday, Weekday::Friday]
        );
        assert_eq!(config.standup.local_time, Time::constant(10, 15, 0, 0));
        assert_eq!(config.standup.time_zone.iana_name(), Some("Europe/Riga"));
        assert_eq!(
            config.standup.claude_path,
            assert_some!(env::home_dir()).join(".local/bin/claude")
        );
        assert_eq!(config.standup.model, "haiku");
        assert_eq!(config.mention_names, ["Example Reader", "EXAMPLE_READER"]);
    }

    fn verify_defaults(config: &Config, _: &Path) {
        assert_eq!(config.jira.project_prefixes, Vec::<String>::new());
        assert_eq!(config.jira.done_within_days, 14);
        assert_eq!(config.github.api_base.as_str(), "https://api.github.com/");
        assert_eq!(config.github.merged_within_days, 14);
        assert_eq!(config.slack.api_base.as_str(), "https://slack.com/api");
        assert_eq!(config.slack.lookback_days, 7);
        assert_eq!(config.workflow, WorkflowConfig::default());
        assert_eq!(config.staging_workflow, None);
        assert_eq!(config.auto_settle, AutoSettleConfig { on_merge: true });
        assert_eq!(config.poll_interval, Duration::from_secs(300));
        assert_eq!(
            config.database_path,
            assert_some!(env::home_dir()).join("Library/Application Support/tocca/tocca.sqlite3")
        );
        assert_eq!(
            config.standup.weekdays,
            [Weekday::Monday, Weekday::Thursday]
        );
        assert_eq!(config.standup.local_time, Time::constant(10, 0, 0, 0));
        assert_eq!(config.standup.time_zone.iana_name(), Some("Europe/Riga"));
        assert_eq!(config.standup.claude_path, Path::new("claude"));
        assert_eq!(config.standup.model, "sonnet");
        assert_eq!(config.mention_names, ["example-reader"]);
    }

    #[rstest]
    #[case::missing_field("missing-email.toml", "jira.account_email")]
    #[case::missing_table("missing-slack.toml", "slack")]
    #[case::bad_jira_url("bad-jira-url.toml", "jira.site_url")]
    #[case::url_credentials("url-credentials.toml", "jira.site_url")]
    #[case::github_endpoint("github-endpoint.toml", "github.api_base")]
    #[case::bad_slack_url("slack-url.toml", "slack.api_base")]
    #[case::bad_email("bad-email.toml", "jira.account_email")]
    #[case::bad_project_prefix("bad-project-prefix.toml", "jira.project_prefixes")]
    #[case::bad_github_login("bad-github-login.toml", "github.login")]
    #[case::blank_slack_id("bad-slack-id.toml", "slack.review_channel_id")]
    #[case::zero_poll("zero-poll.toml", "poll_interval_seconds")]
    #[case::zero_jira_lookback("zero-jira.toml", "jira.done_within_days")]
    #[case::zero_github_lookback("zero-github.toml", "github.merged_within_days")]
    #[case::zero_slack_lookback("zero-slack.toml", "slack.lookback_days")]
    #[case::negative_lookback("negative-lookback.toml", "slack.lookback_days")]
    #[case::blank_database_path("blank-path.toml", "database_path")]
    #[case::blank_workflow_status("blank-status.toml", "workflow.review_status")]
    #[case::blank_staging_workflow("blank-staging-workflow.toml", "workflow.staging_workflow")]
    #[case::unknown_time_zone("bad-time-zone.toml", "standup.time_zone")]
    #[case::invalid_local_time("bad-time.toml", "standup.local_time")]
    #[case::unknown_weekday("bad-weekday.toml", "standup.weekdays[0]")]
    #[case::duplicate_weekday("duplicate-weekdays.toml", "standup.weekdays")]
    #[case::empty_weekdays("empty-weekdays.toml", "standup.weekdays")]
    #[case::blank_cli("blank-cli.toml", "standup.claude_path")]
    #[case::blank_model("blank-model.toml", "standup.model")]
    #[case::blank_mention_name("blank-mention-name.toml", "mention_names")]
    fn field_errors_name_the_setting_and_file(
        fixture_dir: PathBuf,
        #[case] name: &str,
        #[case] expected_field: &str,
    ) {
        let path = fixture_dir.join(name);
        let error = assert_err!(Config::load(Some(&path)));
        assert_matches!(&error, ConfigError::Field { path: actual, field, .. }
            if actual == &path && field == expected_field);
        let message = error.to_string();
        assert!(message.contains(path.to_str().unwrap()));
        assert!(message.contains(expected_field));
        assert!(!message.contains("fixture-secret"));
    }

    #[rstest]
    #[case::unknown_token_setting("token-field.toml")]
    #[case::invalid_toml("malformed.toml")]
    fn parser_diagnostics_keep_file_contents_private(fixture_dir: PathBuf, #[case] name: &str) {
        let path = fixture_dir.join(name);
        let error = assert_err!(Config::load(Some(&path)));
        let message = error.to_string();
        assert!(message.contains(path.to_str().unwrap()));
        assert!(!message.contains("fixture-secret"));
        assert!(!format!("{error:?}").contains("fixture-secret"));
    }

    #[test]
    fn documented_example_loads() {
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.toml");
        assert_ok!(Config::load(Some(&example)));
    }

    #[rstest]
    #[case::unset(None)]
    #[case::empty(Some(""))]
    fn the_config_path_defaults_to_home(#[case] requested: Option<&str>) {
        assert_eq!(
            assert_ok!(config_path(requested.map(OsString::from))),
            assert_some!(env::home_dir()).join(".config/tocca/config.toml")
        );
    }

    #[test]
    fn the_config_variable_names_another_file() {
        assert_eq!(
            assert_ok!(config_path(Some(OsString::from("/srv/tocca.toml")))),
            Path::new("/srv/tocca.toml")
        );
    }
}
