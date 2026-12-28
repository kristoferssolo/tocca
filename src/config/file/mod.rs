mod sections;
mod validate;

use crate::config::{
    Config, ConfigError, default_database_path,
    file::{
        sections::{AutoSettle, GitHub, Jira, Slack, Standup, Workflow},
        validate::{invalid, nonblank, resolve_path},
    },
};
use serde::Deserialize;
use std::{collections::HashSet, ops::Range, path::Path, time::Duration};
use toml::de::Deserializer;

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
struct Checks<'a> {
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
        let decoder =
            Deserializer::parse(input).map_err(|error| syntax_error(path, input, error.span()))?;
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
            auto_settle_on_merge: self.auto_settle.on_merge.unwrap_or(true),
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

/// Maps a TOML parse error span to a line-only [`ConfigError::Syntax`]
pub(super) fn syntax_error(path: &Path, input: &str, span: Option<Range<usize>>) -> ConfigError {
    let start = span.map_or(0, |span| span.start);
    let prefix = input.get(..input.floor_char_boundary(start)).unwrap_or("");
    ConfigError::Syntax {
        path: path.to_owned(),
        line: prefix.split('\n').count(),
    }
}

/// The configured names without a leading `@`, then the GitHub login
fn mention_names(
    path: &Path,
    configured: Vec<String>,
    login: &str,
) -> Result<Vec<String>, ConfigError> {
    let capacity = configured.len().saturating_add(1);
    let mut names: Vec<String> = Vec::with_capacity(capacity);
    let mut seen: HashSet<String> = HashSet::with_capacity(capacity);
    let configured = configured
        .into_iter()
        .map(|name| name.trim().trim_start_matches('@').to_owned());
    for name in configured.chain([login.to_owned()]) {
        nonblank(path, "mention_names", &name)?;
        if seen.insert(name.to_lowercase()) {
            names.push(name);
        }
    }
    Ok(names)
}
