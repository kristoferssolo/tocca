use crate::{
    config::{
        AutoSettleConfig, Config, ConfigError, GitHubConfig, JiraConfig, SlackConfig,
        StandupConfig, home_dir,
    },
    domain::TicketKey,
    engine::WorkflowConfig,
};
use jiff::{
    civil::{Time, Weekday},
    tz::TimeZone,
};
use serde::Deserialize;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
};
use toml::de::Deserializer;
use url::Url;

const JIRA_DONE_DAYS: u32 = 14;
const GITHUB_MERGED_DAYS: u32 = 14;
const SLACK_LOOKBACK_DAYS: u32 = 7;
const POLL_INTERVAL_SECONDS: u64 = 300;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FileConfig {
    jira: Jira,
    github: GitHub,
    slack: Slack,
    poll_interval_seconds: Option<u64>,
    database_path: Option<String>,
    #[serde(default)]
    mention_names: Vec<String>,
    #[serde(default)]
    workflow: Workflow,
    #[serde(default)]
    auto_settle: AutoSettle,
    #[serde(default)]
    standup: Standup,
}

impl FileConfig {
    pub(super) fn parse(path: &Path, input: &str) -> Result<Self, ConfigError> {
        let decoder = Deserializer::parse(input).map_err(|error| {
            let start = error.span().map_or(0, |span| span.start);
            let prefix = input.get(..input.floor_char_boundary(start)).unwrap_or("");
            ConfigError::Syntax {
                path: path.to_owned(),
                line: prefix.split('\n').count(),
            }
        })?;
        serde_path_to_error::deserialize(decoder).map_err(|error| {
            // TOML diagnostics can include raw values and whole source lines.
            let field = error.path().to_string();
            let field = field.trim_matches('.');
            let message = error.inner().message();
            if let Some(name) = message
                .strip_prefix("missing field `")
                .and_then(|message| message.strip_suffix('`'))
            {
                let field = if field.is_empty() {
                    name.to_owned()
                } else {
                    format!("{field}.{name}")
                };
                return invalid(path, &field, "required setting is missing");
            }
            let field = if field.is_empty() { "config" } else { field };
            let reason = if message.starts_with("unknown field ") {
                "unknown setting"
            } else {
                "invalid type or value"
            };
            invalid(path, field, reason)
        })
    }

    pub(super) fn validate(self, path: &Path) -> Result<Config, ConfigError> {
        let poll_seconds = self.poll_interval_seconds.unwrap_or(POLL_INTERVAL_SECONDS);
        if poll_seconds == 0 {
            return Err(invalid(path, "poll_interval_seconds", "must be positive"));
        }
        let database_path = match self.database_path {
            Some(value) => resolve_path(path, "database_path", &value)?,
            None => {
                home_dir("database_path")?.join("Library/Application Support/tocca/tocca.sqlite3")
            }
        };
        let jira = self.jira.validate(path)?;
        let github = self.github.validate(path)?;
        let slack = self.slack.validate(path)?;
        let (workflow, staging_workflow) = self.workflow.validate(path)?;
        let mention_names = mention_names(path, self.mention_names, &github.login)?;
        Ok(Config {
            jira,
            github,
            slack,
            workflow,
            staging_workflow,
            auto_settle: self.auto_settle.into(),
            poll_interval: Duration::from_secs(poll_seconds),
            database_path,
            standup: self.standup.validate(path)?,
            mention_names,
        })
    }
}

/// The configured names without a leading `@`, then the GitHub login
fn mention_names(
    path: &Path,
    configured: Vec<String>,
    login: &str,
) -> Result<Vec<String>, ConfigError> {
    let mut names: Vec<String> = Vec::with_capacity(configured.len().saturating_add(1));
    let configured = configured
        .into_iter()
        .map(|name| name.trim().trim_start_matches('@').to_owned());
    for name in configured.chain([login.to_owned()]) {
        nonblank(path, "mention_names", &name)?;
        let lowercase = name.to_lowercase();
        if !names.iter().any(|known| known.to_lowercase() == lowercase) {
            names.push(name);
        }
    }
    Ok(names)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Jira {
    site_url: String,
    account_email: String,
    #[serde(default)]
    project_prefixes: Vec<String>,
    done_within_days: Option<u32>,
}

impl Jira {
    fn validate(self, path: &Path) -> Result<JiraConfig, ConfigError> {
        let site_url = http_url(path, "jira.site_url", &self.site_url)?;
        let valid_email = self
            .account_email
            .split_once('@')
            .is_some_and(|(local, domain)| {
                !local.is_empty() && !domain.is_empty() && !domain.contains('@')
            })
            && !self.account_email.contains(char::is_whitespace);
        if !valid_email || self.account_email.contains(char::is_control) {
            return Err(invalid(
                path,
                "jira.account_email",
                "expected an email address",
            ));
        }
        let mut project_prefixes = self.project_prefixes;
        for prefix in &mut project_prefixes {
            prefix.make_ascii_uppercase();
            if TicketKey::parse(&format!("{prefix}-1")).is_none() {
                return Err(invalid(
                    path,
                    "jira.project_prefixes",
                    "each prefix must start with an ASCII letter and contain only letters or digits",
                ));
            }
        }
        Ok(JiraConfig {
            site_url,
            account_email: self.account_email,
            project_prefixes,
            done_within_days: positive_days(
                path,
                "jira.done_within_days",
                self.done_within_days.unwrap_or(JIRA_DONE_DAYS),
            )?,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GitHub {
    api_base: Option<String>,
    organization: String,
    login: String,
    merged_within_days: Option<u32>,
}

impl GitHub {
    fn validate(self, path: &Path) -> Result<GitHubConfig, ConfigError> {
        let api_base = http_url(
            path,
            "github.api_base",
            self.api_base.as_deref().unwrap_or("https://api.github.com"),
        )?;
        if api_base.path().trim_end_matches('/').ends_with("/graphql") {
            return Err(invalid(path, "github.api_base", "omit the /graphql suffix"));
        }
        for (field, value) in [
            ("github.organization", &self.organization),
            ("github.login", &self.login),
        ] {
            if value.is_empty()
                || !value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            {
                return Err(invalid(
                    path,
                    field,
                    "expected a GitHub organization or login",
                ));
            }
        }
        Ok(GitHubConfig {
            api_base,
            organization: self.organization,
            login: self.login,
            merged_within_days: positive_days(
                path,
                "github.merged_within_days",
                self.merged_within_days.unwrap_or(GITHUB_MERGED_DAYS),
            )?,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Slack {
    api_base: Option<String>,
    user_id: String,
    review_channel_id: String,
    lookback_days: Option<u32>,
}

impl Slack {
    fn validate(self, path: &Path) -> Result<SlackConfig, ConfigError> {
        let api_base = http_url(
            path,
            "slack.api_base",
            self.api_base.as_deref().unwrap_or("https://slack.com/api"),
        )?;
        if !is_slack_id(&self.user_id, ['U', 'W']) {
            return Err(invalid(path, "slack.user_id", "expected a Slack user ID"));
        }
        if !is_slack_id(&self.review_channel_id, ['C', 'G']) {
            return Err(invalid(
                path,
                "slack.review_channel_id",
                "expected a Slack channel ID",
            ));
        }
        Ok(SlackConfig {
            api_base,
            user_id: self.user_id,
            review_channel_id: self.review_channel_id,
            lookback_days: positive_days(
                path,
                "slack.lookback_days",
                self.lookback_days.unwrap_or(SLACK_LOOKBACK_DAYS),
            )?,
        })
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Workflow {
    review_status: Option<String>,
    after_merge_status: Option<String>,
    start_status: Option<String>,
    #[serde(rename = "staging_workflow")]
    staging: Option<String>,
}

impl Workflow {
    fn validate(self, path: &Path) -> Result<(WorkflowConfig, Option<String>), ConfigError> {
        let defaults = WorkflowConfig::default();
        let review_status = self.review_status.unwrap_or(defaults.review_status);
        let after_merge_status = self
            .after_merge_status
            .unwrap_or(defaults.after_merge_status);
        nonblank(path, "workflow.review_status", &review_status)?;
        nonblank(path, "workflow.after_merge_status", &after_merge_status)?;
        if let Some(staging) = &self.staging {
            nonblank(path, "workflow.staging_workflow", staging)?;
        }
        let start_status = self.start_status.unwrap_or(defaults.start_status);
        nonblank(path, "workflow.start_status", &start_status)?;
        let workflow = WorkflowConfig {
            review_status,
            after_merge_status,
            start_status,
        };
        Ok((workflow, self.staging))
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct AutoSettle {
    on_merge: Option<bool>,
}

impl From<AutoSettle> for AutoSettleConfig {
    fn from(settings: AutoSettle) -> Self {
        let defaults = Self::default();
        Self {
            on_merge: settings.on_merge.unwrap_or(defaults.on_merge),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Standup {
    weekdays: Option<Vec<Day>>,
    local_time: Option<String>,
    time_zone: Option<String>,
    claude_path: Option<String>,
    model: Option<String>,
}

impl Standup {
    fn validate(self, path: &Path) -> Result<StandupConfig, ConfigError> {
        let weekdays = self.weekdays.map_or_else(
            || vec![Weekday::Monday, Weekday::Thursday],
            |days| days.into_iter().map(Weekday::from).collect(),
        );
        let mut seen = HashSet::with_capacity(weekdays.len());
        if weekdays.is_empty() || !weekdays.iter().all(|day| seen.insert(*day)) {
            return Err(invalid(
                path,
                "standup.weekdays",
                "expected at least one weekday without duplicates",
            ));
        }
        let local_time = match self.local_time {
            Some(time) => time.parse().map_err(|_| {
                invalid(
                    path,
                    "standup.local_time",
                    "expected a valid local time such as 09:30",
                )
            })?,
            None => Time::constant(10, 0, 0, 0),
        };
        let zone = self.time_zone.as_deref().unwrap_or("Europe/Riga");
        let time_zone = TimeZone::get(zone)
            .map_err(|_| invalid(path, "standup.time_zone", "expected a known IANA time zone"))?;
        let program = self.claude_path.unwrap_or_else(|| "claude".to_owned());
        nonblank(path, "standup.claude_path", &program)?;
        let claude_path = if program.contains('/') || program == "~" {
            resolve_path(path, "standup.claude_path", &program)?
        } else {
            PathBuf::from(program)
        };
        let model = self.model.unwrap_or_else(|| "sonnet".to_owned());
        nonblank(path, "standup.model", &model)?;
        Ok(StandupConfig {
            weekdays,
            local_time,
            time_zone,
            claude_path,
            model,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Day {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl From<Day> for Weekday {
    fn from(day: Day) -> Self {
        match day {
            Day::Monday => Self::Monday,
            Day::Tuesday => Self::Tuesday,
            Day::Wednesday => Self::Wednesday,
            Day::Thursday => Self::Thursday,
            Day::Friday => Self::Friday,
            Day::Saturday => Self::Saturday,
            Day::Sunday => Self::Sunday,
        }
    }
}

fn http_url(path: &Path, field: &str, value: &str) -> Result<Url, ConfigError> {
    let error = || {
        invalid(
            path,
            field,
            "expected an absolute HTTP(S) URL without credentials, query, or fragment",
        )
    };
    let (scheme, address) = value.split_once("://").ok_or_else(error)?;
    let url = Url::parse(value).map_err(|_| error())?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || address.starts_with('/')
        || value.contains('\\')
        || value.contains(|c: char| c.is_whitespace() || c.is_control())
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(error());
    }
    Ok(url)
}

fn is_slack_id(id: &str, prefixes: [char; 2]) -> bool {
    id.strip_prefix(prefixes).is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    })
}

fn positive_days(path: &Path, field: &str, days: u32) -> Result<u32, ConfigError> {
    if days == 0 {
        return Err(invalid(path, field, "must be positive"));
    }
    Ok(days)
}

fn nonblank(path: &Path, field: &str, value: &str) -> Result<(), ConfigError> {
    if value.trim().is_empty() || value.contains(char::is_control) {
        return Err(invalid(
            path,
            field,
            "expected nonblank text without control characters",
        ));
    }
    Ok(())
}

fn resolve_path(config: &Path, field: &'static str, value: &str) -> Result<PathBuf, ConfigError> {
    nonblank(config, field, value)?;
    if value == "~" {
        return home_dir(field);
    }
    if let Some(relative) = value.strip_prefix("~/") {
        return Ok(home_dir(field)?.join(relative.trim_start_matches('/')));
    }
    let path = PathBuf::from(value);
    if path.is_absolute() {
        return Ok(path);
    }
    Ok(config.parent().unwrap_or_else(|| Path::new("")).join(path))
}

fn invalid(path: &Path, field: &str, reason: &'static str) -> ConfigError {
    ConfigError::Field {
        path: path.to_owned(),
        field: field.to_owned(),
        reason,
    }
}
