use crate::{
    config::{
        AutoSettleConfig, Config, ConfigError, GitHubConfig, JiraConfig, SlackConfig,
        StandupConfig, default_database_path, home_dir,
    },
    domain::TicketKey,
    engine::WorkflowConfig,
    settings::{DEFAULT_STANDUP_PROMPT, Provider},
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
const MISSING: &str = "required setting is missing";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FileConfig {
    jira: Option<Jira>,
    github: Option<GitHub>,
    slack: Option<Slack>,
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

/// Collects field errors so that validation reports every problem at once
pub(super) struct Checks<'a> {
    path: &'a Path,
    errors: Vec<ConfigError>,
}

impl<'a> Checks<'a> {
    const fn new(path: &'a Path) -> Self {
        Self {
            path,
            errors: Vec::new(),
        }
    }

    /// Keeps the error of `result`, if any, and passes its value on
    fn take<T>(&mut self, result: Result<T, ConfigError>) -> Option<T> {
        result.map_err(|error| self.errors.push(error)).ok()
    }

    fn invalid(&mut self, field: &str, reason: &'static str) {
        self.errors.push(invalid(self.path, field, reason));
    }

    /// The value of a required setting, or an error when it is missing
    fn required(&mut self, field: &str, value: Option<String>) -> Option<String> {
        if value.is_none() {
            self.invalid(field, MISSING);
        }
        value
    }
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
            let field = if field.is_empty() { "config" } else { field };
            let reason = if error.inner().message().starts_with("unknown field ") {
                "unknown setting"
            } else {
                "invalid type or value"
            };
            invalid(path, field, reason)
        })
    }

    /// The validated config, or the first problem in file order
    pub(super) fn validate(self, path: &Path) -> Result<Config, ConfigError> {
        self.check(path).map_err(|errors| {
            errors
                .into_iter()
                .next()
                .unwrap_or_else(|| invalid(path, "config", "invalid type or value"))
        })
    }

    /// The validated config, or every problem in file order
    pub(super) fn check(self, path: &Path) -> Result<Config, Vec<ConfigError>> {
        let mut checks = Checks::new(path);
        let config = self.check_with(&mut checks);
        match config {
            Some(config) if checks.errors.is_empty() => Ok(config),
            _ => Err(checks.errors),
        }
    }

    fn check_with(self, checks: &mut Checks<'_>) -> Option<Config> {
        let path = checks.path;
        let poll_seconds = self.poll_interval_seconds.unwrap_or(POLL_INTERVAL_SECONDS);
        if poll_seconds == 0 {
            checks.invalid("poll_interval_seconds", "must be positive");
        }
        let database_path = checks.take(
            self.database_path
                .map_or_else(default_database_path, |value| {
                    resolve_path(path, "database_path", &value)
                }),
        );
        let jira = required_table(checks, "jira", self.jira).and_then(|jira| jira.check(checks));
        let github =
            required_table(checks, "github", self.github).and_then(|github| github.check(checks));
        let slack =
            required_table(checks, "slack", self.slack).and_then(|slack| slack.check(checks));
        let workflow = self.workflow.check(checks);
        let mention_names = github
            .as_ref()
            .and_then(|github| checks.take(mention_names(path, self.mention_names, &github.login)));
        let standup = self.standup.check(checks);
        let (workflow, staging_workflow) = workflow?;
        Some(Config {
            jira: jira?,
            github: github?,
            slack: slack?,
            workflow,
            staging_workflow,
            auto_settle: self.auto_settle.into(),
            poll_interval: Duration::from_secs(poll_seconds),
            database_path: database_path?,
            standup: standup?,
            mention_names: mention_names?,
        })
    }
}

fn required_table<T>(checks: &mut Checks<'_>, field: &str, table: Option<T>) -> Option<T> {
    if table.is_none() {
        checks.invalid(field, MISSING);
    }
    table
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
    site_url: Option<String>,
    account_email: Option<String>,
    #[serde(default)]
    project_prefixes: Vec<String>,
    done_within_days: Option<u32>,
}

impl Jira {
    fn check(self, checks: &mut Checks<'_>) -> Option<JiraConfig> {
        let path = checks.path;
        let site_url = checks
            .required("jira.site_url", self.site_url)
            .and_then(|url| checks.take(http_url(path, "jira.site_url", &url)));
        let account_email = checks
            .required("jira.account_email", self.account_email)
            .filter(|email| {
                let valid = is_email(email);
                if !valid {
                    checks.invalid("jira.account_email", "expected an email address");
                }
                valid
            });
        let mut project_prefixes = self.project_prefixes;
        for prefix in &mut project_prefixes {
            prefix.make_ascii_uppercase();
        }
        if project_prefixes
            .iter()
            .any(|prefix| TicketKey::parse(&format!("{prefix}-1")).is_none())
        {
            checks.invalid(
                "jira.project_prefixes",
                "each prefix must start with an ASCII letter and contain only letters or digits",
            );
        }
        let done_within_days = checks.take(positive_days(
            path,
            "jira.done_within_days",
            self.done_within_days.unwrap_or(JIRA_DONE_DAYS),
        ));
        Some(JiraConfig {
            site_url: site_url?,
            account_email: account_email?,
            project_prefixes,
            done_within_days: done_within_days?,
        })
    }
}

fn is_email(value: &str) -> bool {
    value.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty() && !domain.is_empty() && !domain.contains('@')
    }) && !value.contains(char::is_whitespace)
        && !value.contains(char::is_control)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GitHub {
    api_base: Option<String>,
    organization: Option<String>,
    login: Option<String>,
    merged_within_days: Option<u32>,
}

impl GitHub {
    fn check(self, checks: &mut Checks<'_>) -> Option<GitHubConfig> {
        let path = checks.path;
        let api_base = checks
            .take(http_url(
                path,
                "github.api_base",
                self.api_base.as_deref().unwrap_or("https://api.github.com"),
            ))
            .filter(|url| {
                let graphql = url.path().trim_end_matches('/').ends_with("/graphql");
                if graphql {
                    checks.invalid("github.api_base", "omit the /graphql suffix");
                }
                !graphql
            });
        let mut identity = |field: &str, value: Option<String>| {
            checks.required(field, value).filter(|value| {
                let valid = !value.is_empty()
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
                if !valid {
                    checks.invalid(field, "expected a GitHub organization or login");
                }
                valid
            })
        };
        let organization = identity("github.organization", self.organization);
        let login = identity("github.login", self.login);
        let merged_within_days = checks.take(positive_days(
            path,
            "github.merged_within_days",
            self.merged_within_days.unwrap_or(GITHUB_MERGED_DAYS),
        ));
        Some(GitHubConfig {
            api_base: api_base?,
            organization: organization?,
            login: login?,
            merged_within_days: merged_within_days?,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Slack {
    api_base: Option<String>,
    user_id: Option<String>,
    review_channel_id: Option<String>,
    lookback_days: Option<u32>,
    #[serde(default)]
    excluded_channels: Vec<String>,
}

impl Slack {
    fn check(self, checks: &mut Checks<'_>) -> Option<SlackConfig> {
        let path = checks.path;
        let api_base = checks.take(http_url(
            path,
            "slack.api_base",
            self.api_base.as_deref().unwrap_or("https://slack.com/api"),
        ));
        let mut slack_id = |field: &str, value: Option<String>, prefixes, reason| {
            checks.required(field, value).filter(|id| {
                let valid = is_slack_id(id, prefixes);
                if !valid {
                    checks.invalid(field, reason);
                }
                valid
            })
        };
        let user_id = slack_id(
            "slack.user_id",
            self.user_id,
            ['U', 'W'],
            "expected a Slack user ID",
        );
        let review_channel_id = slack_id(
            "slack.review_channel_id",
            self.review_channel_id,
            ['C', 'G'],
            "expected a Slack channel ID",
        );
        let lookback_days = checks.take(positive_days(
            path,
            "slack.lookback_days",
            self.lookback_days.unwrap_or(SLACK_LOOKBACK_DAYS),
        ));
        let excluded_channels = self
            .excluded_channels
            .iter()
            .map(|channel| channel.trim().trim_start_matches('#').to_owned())
            .collect::<Vec<_>>();
        if excluded_channels
            .iter()
            .any(|channel| channel.is_empty() || channel.contains(char::is_whitespace))
        {
            checks.invalid(
                "slack.excluded_channels",
                "expected channel names or IDs without spaces",
            );
        }
        Some(SlackConfig {
            api_base: api_base?,
            user_id: user_id?,
            review_channel_id: review_channel_id?,
            lookback_days: lookback_days?,
            excluded_channels,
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
    fn check(self, checks: &mut Checks<'_>) -> Option<(WorkflowConfig, Option<String>)> {
        let defaults = WorkflowConfig::default();
        let review_status = status(
            checks,
            "workflow.review_status",
            self.review_status,
            defaults.review_status,
        );
        let after_merge_status = status(
            checks,
            "workflow.after_merge_status",
            self.after_merge_status,
            defaults.after_merge_status,
        );
        let staging_ok = self.staging.as_ref().is_none_or(|staging| {
            checks
                .take(nonblank(checks.path, "workflow.staging_workflow", staging))
                .is_some()
        });
        let start_status = status(
            checks,
            "workflow.start_status",
            self.start_status,
            defaults.start_status,
        );
        let workflow = WorkflowConfig {
            review_status: review_status?,
            after_merge_status: after_merge_status?,
            start_status: start_status?,
        };
        staging_ok.then_some((workflow, self.staging))
    }
}

/// A workflow status name, or `default` when unset
fn status(
    checks: &mut Checks<'_>,
    field: &str,
    value: Option<String>,
    default: String,
) -> Option<String> {
    let value = value.unwrap_or(default);
    checks
        .take(nonblank(checks.path, field, &value))
        .map(|()| value)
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
    #[serde(default)]
    provider: Provider,
    claude_path: Option<String>,
    model: Option<String>,
    codex_path: Option<String>,
    codex_model: Option<String>,
    prompt: Option<String>,
}

impl Standup {
    fn check(self, checks: &mut Checks<'_>) -> Option<StandupConfig> {
        let path = checks.path;
        let weekdays = self.weekdays.map_or_else(
            || vec![Weekday::Monday, Weekday::Thursday],
            |days| days.into_iter().map(Weekday::from).collect(),
        );
        let mut seen = HashSet::with_capacity(weekdays.len());
        let weekdays_ok = !weekdays.is_empty() && weekdays.iter().all(|day| seen.insert(*day));
        if !weekdays_ok {
            checks.invalid(
                "standup.weekdays",
                "expected at least one weekday without duplicates",
            );
        }
        let local_time = self
            .local_time
            .map_or(Ok(Time::constant(10, 0, 0, 0)), |time| time.parse::<Time>())
            .ok()
            .or_else(|| {
                checks.invalid(
                    "standup.local_time",
                    "expected a valid local time such as 09:30",
                );
                None
            });
        let zone = self.time_zone.as_deref().unwrap_or("Europe/Riga");
        let time_zone = TimeZone::get(zone).ok().or_else(|| {
            checks.invalid("standup.time_zone", "expected a known IANA time zone");
            None
        });
        // Settings hides the other provider's values, so they are not checked
        let (path_field, program, model_field, model) = match self.provider {
            Provider::Claude => (
                "standup.claude_path",
                self.claude_path,
                "standup.model",
                Some(self.model.unwrap_or_else(|| "sonnet".to_owned())),
            ),
            Provider::Codex => (
                "standup.codex_path",
                self.codex_path,
                "standup.codex_model",
                self.codex_model,
            ),
        };
        let program = program.unwrap_or_else(|| self.provider.key().to_owned());
        let cli_path = if program.contains('/') || program == "~" {
            checks.take(resolve_path(path, path_field, &program))
        } else {
            checks
                .take(nonblank(path, path_field, &program))
                .map(|()| PathBuf::from(program))
        };
        let model = checks
            .take(
                model
                    .as_deref()
                    .map_or(Ok(()), |model| nonblank(path, model_field, model)),
            )
            .map(|()| model);
        let prompt = self
            .prompt
            .unwrap_or_else(|| DEFAULT_STANDUP_PROMPT.to_owned());
        let prompt_ok = !prompt.trim().is_empty();
        if !prompt_ok {
            checks.invalid("standup.prompt", "expected nonblank text");
        }
        Some(StandupConfig {
            weekdays: weekdays_ok.then_some(weekdays)?,
            local_time: local_time?,
            time_zone: time_zone?,
            provider: self.provider,
            cli_path: cli_path?,
            model: model?,
            prompt: prompt_ok.then_some(prompt)?,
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
