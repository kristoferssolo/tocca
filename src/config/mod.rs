//! Local configuration and credentials for the server process

mod file;
mod form;
mod secrets;

#[cfg(windows)]
pub use crate::config::secrets::CredentialManager;
#[cfg(target_os = "macos")]
pub use crate::config::secrets::LoginKeychain;
#[cfg(unix)]
pub use crate::config::secrets::authenticate;
#[cfg(target_os = "linux")]
pub use crate::config::secrets::{SecretService, ServiceProblem};
pub use crate::config::{
    form::{ConfigFile, SaveError, field_error},
    secrets::{SecretError, SecretStore, SecretToken, TokenKind, open_store},
};
use crate::{config::file::FileConfig, engine::WorkflowConfig, settings::Provider};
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
    /// Names without `#`, or ids, of channels and DMs whose messages stay out
    /// of the inbox
    pub excluded_channels: Vec<String>,
}

/// When threads settle without the user marking them
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoSettleConfig {
    /// Settle a thread once its pull requests merge and its tickets move on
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
    pub provider: Provider,
    /// The selected provider's CLI
    pub cli_path: PathBuf,
    /// `None` leaves the choice to the CLI
    pub model: Option<String>,
    /// What the draft should say and how, without the reply format
    pub prompt: String,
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

/// Overrides the platform's config file location
pub const CONFIG_VAR: &str = "TOCCA_CONFIG";
/// Names the folder for settings: always set on Windows, optional on Linux
const CONFIG_HOME_VAR: &str = if cfg!(windows) {
    "APPDATA"
} else {
    "XDG_CONFIG_HOME"
};
/// Names the folder for data: always set on Windows, optional on Linux
const DATA_HOME_VAR: &str = if cfg!(windows) {
    "LOCALAPPDATA"
} else {
    "XDG_DATA_HOME"
};

impl Config {
    /// Returns the explicitly configured path or the user's tocca/config.toml
    /// under the Linux XDG config directory, `%APPDATA%` on Windows, or
    /// ~/.config
    ///
    /// # Errors
    /// Returns [`ConfigError::HomeDirectory`] if the home directory is unavailable.
    pub fn default_path() -> Result<PathBuf, ConfigError> {
        config_path(env::var_os(CONFIG_VAR), env::var_os(CONFIG_HOME_VAR))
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

/// The folder a platform variable names. Linux XDG overrides must be absolute,
/// even when the working directory is known. macOS uses neither variable.
fn platform_directory(value: Option<OsString>) -> Option<PathBuf> {
    value
        .map(PathBuf::from)
        .filter(|dir| cfg!(any(target_os = "linux", windows)) && dir.is_absolute())
}

fn config_path(
    requested: Option<OsString>,
    config_home: Option<OsString>,
) -> Result<PathBuf, ConfigError> {
    if let Some(path) = requested.filter(|path| !path.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    let dir = match platform_directory(config_home) {
        Some(dir) => dir,
        None => home_dir("the config file")?.join(".config"),
    };
    Ok(dir.join("tocca/config.toml"))
}

pub(crate) fn default_database_path() -> Result<PathBuf, ConfigError> {
    database_path(env::var_os(DATA_HOME_VAR), env::home_dir())
}

fn database_path(
    data_home: Option<OsString>,
    home: Option<PathBuf>,
) -> Result<PathBuf, ConfigError> {
    const FILE: &str = "tocca/tocca.sqlite3";
    if let Some(dir) = platform_directory(data_home) {
        return Ok(dir.join(FILE));
    }
    let home = home.ok_or(ConfigError::HomeDirectory {
        setting: "database_path",
    })?;
    let previous = home.join("Library/Application Support").join(FILE);
    if cfg!(target_os = "linux") {
        let standard = home.join(".local/share").join(FILE);
        // Keep existing notes and marks when upgrading a Linux install
        // that used the earlier implicit default. Never move a database.
        if standard.exists() || !previous.is_file() {
            return Ok(standard);
        }
    }
    Ok(previous)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::DEFAULT_STANDUP_PROMPT;
    use claims::{assert_err, assert_none, assert_ok, assert_some, assert_some_eq};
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
        assert_eq!(config.slack.excluded_channels, ["fun", "C0INTERNAL"]);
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
            config.standup.cli_path,
            assert_some!(env::home_dir()).join(".local/bin/claude")
        );
        assert_some_eq!(config.standup.model.as_deref(), "haiku");
        assert_eq!(config.standup.prompt, "Keep it short.\nSkip reviews.\n");
        assert_eq!(config.mention_names, ["Example Reader", "EXAMPLE_READER"]);
    }

    fn verify_defaults(config: &Config, _: &Path) {
        assert_eq!(config.jira.project_prefixes, Vec::<String>::new());
        assert_eq!(config.jira.done_within_days, 14);
        assert_eq!(config.github.api_base.as_str(), "https://api.github.com/");
        assert_eq!(config.github.merged_within_days, 14);
        assert_eq!(config.slack.api_base.as_str(), "https://slack.com/api");
        assert_eq!(config.slack.lookback_days, 7);
        assert_eq!(config.slack.excluded_channels, Vec::<String>::new());
        assert_eq!(config.workflow, WorkflowConfig::default());
        assert_eq!(config.staging_workflow, None);
        assert_eq!(config.auto_settle, AutoSettleConfig { on_merge: true });
        assert_eq!(config.poll_interval, Duration::from_secs(300));
        assert_eq!(config.database_path, assert_ok!(default_database_path()));
        assert_eq!(
            config.standup.weekdays,
            [Weekday::Monday, Weekday::Thursday]
        );
        assert_eq!(config.standup.local_time, Time::constant(10, 0, 0, 0));
        assert_eq!(config.standup.time_zone.iana_name(), Some("Europe/Riga"));
        assert_eq!(config.standup.provider, Provider::Claude);
        assert_eq!(config.standup.cli_path, Path::new("claude"));
        assert_some_eq!(config.standup.model.as_deref(), "sonnet");
        assert_eq!(config.standup.prompt, DEFAULT_STANDUP_PROMPT);
        assert_eq!(config.mention_names, ["example-reader"]);
    }

    const MINIMAL: &str = include_str!("../../tests/fixtures/config/minimal.toml");

    fn write_config(dir: &tempfile::TempDir, content: &str) -> PathBuf {
        let path = dir.path().join("config.toml");
        assert_ok!(fs::write(&path, content));
        path
    }

    #[test]
    fn each_provider_keeps_its_own_cli_and_model() {
        let dir = assert_ok!(tempfile::tempdir());
        let path = write_config(
            &dir,
            &format!(
                "{MINIMAL}\n[standup]\nprovider = \"codex\"\nclaude_path = \"claude\"\nmodel = \"haiku\"\n"
            ),
        );
        let standup = assert_ok!(Config::load(Some(&path))).standup;
        assert_eq!(standup.provider, Provider::Codex);
        assert_eq!(standup.cli_path, Path::new("codex"));
        assert_none!(standup.model);
    }

    #[rstest]
    #[case::missing_table(
        "[jira]\nsite_url = \"https://jira.example.test\"\naccount_email = \"reader@example.test\"\n[github]\norganization = \"o\"\nlogin = \"u\"\n",
        "slack"
    )]
    #[case::bad_jira_url(
        &MINIMAL.replace("https://jira.example.test", "ftp://jira.example.test"),
        "jira.site_url"
    )]
    #[case::url_credentials(
        &MINIMAL.replace("https://jira.example.test", "https://user:fixture-secret@jira.example.test"),
        "jira.site_url"
    )]
    #[case::bad_email(&MINIMAL.replace("reader@example.test", "not-an-email"), "jira.account_email")]
    #[case::zero_poll(&format!("poll_interval_seconds = 0\n{MINIMAL}"), "poll_interval_seconds")]
    #[case::zero_jira_lookback(
        &MINIMAL.replace("[jira]\n", "[jira]\ndone_within_days = 0\n"),
        "jira.done_within_days"
    )]
    #[case::blank_path(&format!("database_path = \" \"\n{MINIMAL}"), "database_path")]
    #[case::empty_weekdays(&format!("{MINIMAL}\n[standup]\nweekdays = []\n"), "standup.weekdays")]
    #[case::blank_mention_name(&format!("mention_names = [\" \"]\n{MINIMAL}"), "mention_names")]
    #[case::bad_slack_url(
        &format!("{MINIMAL}api_base = \"ftp://chat.example.test\"\n"),
        "slack.api_base"
    )]
    #[case::zero_github_lookback(
        &MINIMAL.replace("[github]\n", "[github]\nmerged_within_days = 0\n"),
        "github.merged_within_days"
    )]
    #[case::zero_slack_lookback(&format!("{MINIMAL}lookback_days = 0\n"), "slack.lookback_days")]
    #[case::blank_workflow_status(
        &format!("{MINIMAL}\n[workflow]\nreview_status = \" \"\n"),
        "workflow.review_status"
    )]
    #[case::blank_staging_workflow(
        &format!("{MINIMAL}\n[workflow]\nstaging_workflow = \" \"\n"),
        "workflow.staging_workflow"
    )]
    #[case::blank_cli(&format!("{MINIMAL}\n[standup]\nclaude_path = \" \"\n"), "standup.claude_path")]
    #[case::blank_model(&format!("{MINIMAL}\n[standup]\nmodel = \" \"\n"), "standup.model")]
    #[case::unknown_provider(&format!("{MINIMAL}\n[standup]\nprovider = \"other\"\n"), "standup.provider")]
    #[case::blank_prompt(&format!("{MINIMAL}\n[standup]\nprompt = \" \"\n"), "standup.prompt")]
    fn field_errors_name_the_setting_and_file(#[case] content: &str, #[case] expected_field: &str) {
        let dir = assert_ok!(tempfile::tempdir());
        let path = write_config(&dir, content);
        let error = assert_err!(Config::load(Some(&path)));
        assert_matches!(&error, ConfigError::Field { path: actual, field, .. }
            if actual == &path && field == expected_field);
        let message = error.to_string();
        assert!(message.contains(path.to_str().unwrap()));
        assert!(message.contains(expected_field));
        assert!(!message.contains("fixture-secret"));
    }

    #[rstest]
    #[case::unknown_token_setting(&format!("{MINIMAL}token = \"fixture-secret\"\n"))]
    #[case::invalid_toml(&format!("{MINIMAL}token = \"fixture-secret\n"))]
    fn parser_diagnostics_keep_file_contents_private(#[case] content: &str) {
        let dir = assert_ok!(tempfile::tempdir());
        let path = write_config(&dir, content);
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
    #[case::unset(None, None)]
    #[case::empty(Some(""), Some(""))]
    #[case::relative_xdg(None, Some("relative"))]
    fn the_config_path_defaults_to_home(
        #[case] requested: Option<&str>,
        #[case] config_home: Option<&str>,
    ) {
        assert_eq!(
            assert_ok!(config_path(
                requested.map(OsString::from),
                config_home.map(OsString::from)
            )),
            assert_some!(env::home_dir()).join(".config/tocca/config.toml")
        );
    }

    #[test]
    fn the_config_variable_names_another_file() {
        assert_eq!(
            assert_ok!(config_path(
                Some("/srv/tocca.toml".into()),
                Some("/config".into())
            )),
            Path::new("/srv/tocca.toml")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_uses_independent_xdg_directories_even_without_a_home() {
        assert_eq!(
            assert_ok!(config_path(None, Some("/config".into()))),
            Path::new("/config/tocca/config.toml")
        );
        assert_eq!(
            assert_ok!(database_path(Some("/data".into()), None)),
            Path::new("/data/tocca/tocca.sqlite3")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_keeps_settings_and_data_under_app_data() {
        assert_eq!(
            assert_ok!(config_path(None, Some(r"C:\Roaming".into()))),
            Path::new(r"C:\Roaming\tocca\config.toml")
        );
        assert_eq!(
            assert_ok!(database_path(Some(r"C:\Local".into()), None)),
            Path::new(r"C:\Local\tocca\tocca.sqlite3")
        );
    }

    #[test]
    fn database_defaults_respect_existing_local_data() {
        let dir = assert_ok!(tempfile::tempdir());
        let home = dir.path();
        let legacy = home.join("Library/Application Support/tocca/tocca.sqlite3");
        let linux = home.join(".local/share/tocca/tocca.sqlite3");
        let standard = if cfg!(target_os = "linux") {
            &linux
        } else {
            &legacy
        };
        let resolve = || {
            assert_ok!(database_path(
                Some("relative".into()),
                Some(home.to_owned())
            ))
        };
        assert_eq!(&resolve(), standard);
        assert_ok!(fs::create_dir_all(assert_some!(legacy.parent())));
        assert_ok!(fs::write(&legacy, "existing"));
        assert_eq!(resolve(), legacy);
        assert_ok!(fs::create_dir_all(assert_some!(linux.parent())));
        assert_ok!(fs::write(&linux, "new"));
        assert_eq!(&resolve(), standard);
    }
}
