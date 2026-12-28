use crate::{
    config::{
        AutoSettleConfig, GitHubConfig, JiraConfig, SlackConfig, StandupConfig,
        file::{
            Checks,
            validate::{http_url, is_email, is_slack_id, nonblank, positive_days, resolve_path},
        },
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
use std::path::PathBuf;

const JIRA_DONE_DAYS: u32 = 14;
const GITHUB_MERGED_DAYS: u32 = 14;
const SLACK_LOOKBACK_DAYS: u32 = 7;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Jira {
    site_url: Option<String>,
    account_email: Option<String>,
    #[serde(default)]
    project_prefixes: Vec<String>,
    done_within_days: Option<u32>,
}

impl Jira {
    pub(super) fn check(self, checks: &mut Checks<'_>) -> Option<JiraConfig> {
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
            .any(|prefix| !TicketKey::is_valid_project(prefix))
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GitHub {
    api_base: Option<String>,
    organization: Option<String>,
    login: Option<String>,
    merged_within_days: Option<u32>,
}

impl GitHub {
    pub(super) fn check(self, checks: &mut Checks<'_>) -> Option<GitHubConfig> {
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
pub(super) struct Slack {
    api_base: Option<String>,
    user_id: Option<String>,
    review_channel_id: Option<String>,
    lookback_days: Option<u32>,
    #[serde(default)]
    excluded_channels: Vec<String>,
}

impl Slack {
    pub(super) fn check(self, checks: &mut Checks<'_>) -> Option<SlackConfig> {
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
            .into_iter()
            .map(|channel| {
                let trimmed = channel.trim().trim_start_matches('#');
                if trimmed.len() == channel.len() {
                    channel
                } else {
                    trimmed.to_owned()
                }
            })
            .collect::<Vec<_>>();
        if excluded_channels
            .iter()
            .any(|channel| channel.is_empty() || channel.contains(char::is_whitespace))
        {
            checks.invalid(
                "slack.excluded_channels",
                "expected channel names, DM names, or IDs without spaces",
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
pub(super) struct Workflow {
    review_status: Option<String>,
    after_merge_status: Option<String>,
    start_status: Option<String>,
    #[serde(rename = "staging_workflow")]
    staging: Option<String>,
}

impl Workflow {
    pub(super) fn check(self, checks: &mut Checks<'_>) -> Option<(WorkflowConfig, Option<String>)> {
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
pub(super) struct AutoSettle {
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
pub(super) struct Standup {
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
    pub(super) fn check(self, checks: &mut Checks<'_>) -> Option<StandupConfig> {
        let path = checks.path;
        let weekdays = self.weekdays.map_or_else(
            || vec![Weekday::Monday, Weekday::Thursday],
            |days| days.into_iter().map(Weekday::from).collect(),
        );
        let mut seen_days: u8 = 0;
        let weekdays_ok = !weekdays.is_empty()
            && weekdays.iter().all(|day| {
                let bit = 1_u8 << day.to_monday_zero_offset();
                let fresh = (seen_days & bit) == 0;
                seen_days |= bit;
                fresh
            });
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
