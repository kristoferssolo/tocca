//! Setting sections, input kinds, and field metadata for `config.toml`.

use crate::settings::{Provider, Service};
use serde::{Deserialize, Serialize};

/// A group of settings, in the order the screen lists them
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Section {
    General,
    Jira,
    GitHub,
    Slack,
    Workflow,
    Standup,
}

impl Section {
    pub const ALL: [Self; 6] = [
        Self::General,
        Self::Jira,
        Self::GitHub,
        Self::Slack,
        Self::Workflow,
        Self::Standup,
    ];

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Jira => "Jira",
            Self::GitHub => "GitHub",
            Self::Slack => "Slack",
            Self::Workflow => "Workflow",
            Self::Standup => "Standup",
        }
    }

    /// The source whose token this section holds
    #[must_use]
    pub const fn service(self) -> Option<Service> {
        match self {
            Self::Jira => Some(Service::Jira),
            Self::GitHub => Some(Service::GitHub),
            Self::Slack => Some(Service::Slack),
            Self::General | Self::Workflow | Self::Standup => None,
        }
    }

    /// The settings in this section, in screen order
    pub fn fields(self) -> impl Iterator<Item = Field> {
        Field::ALL
            .into_iter()
            .filter(move |field| field.section() == self)
    }
}

/// How a setting is entered
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    /// Text over several lines
    Prompt,
    /// A positive whole number
    Number,
    /// Comma-separated text, stored as a TOML array of strings
    List,
    /// On or off
    Toggle,
    /// Days of the week, stored as lowercase English names
    Weekdays,
    /// A local time such as `10:00`
    Time,
    /// An IANA time zone name
    TimeZone,
    /// The key of a [`Provider`]
    Provider,
    /// Shown, but changed only by editing config.toml
    ReadOnly,
}

/// One setting in config.toml
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Field {
    PollInterval,
    MentionNames,
    DatabasePath,
    JiraSiteUrl,
    JiraAccountEmail,
    JiraProjectPrefixes,
    JiraDoneWithinDays,
    GitHubApiBase,
    GitHubOrganization,
    GitHubLogin,
    GitHubMergedWithinDays,
    SlackApiBase,
    SlackUserId,
    SlackReviewChannelId,
    SlackLookbackDays,
    SlackExcludedChannels,
    ReviewStatus,
    AfterMergeStatus,
    StartStatus,
    StagingWorkflow,
    AutoSettleOnMerge,
    StandupWeekdays,
    StandupLocalTime,
    StandupTimeZone,
    StandupProvider,
    StandupClaudePath,
    StandupModel,
    StandupCodexPath,
    StandupCodexModel,
    StandupPrompt,
}

struct FieldMeta {
    key: &'static str,
    section: Section,
    provider: Option<Provider>,
    label: &'static str,
    kind: Kind,
    placeholder: &'static str,
    required: bool,
    hint: Option<&'static str>,
}

impl FieldMeta {
    const fn text(
        key: &'static str,
        section: Section,
        label: &'static str,
        placeholder: &'static str,
    ) -> Self {
        Self {
            key,
            section,
            provider: None,
            label,
            kind: Kind::Text,
            placeholder,
            required: false,
            hint: None,
        }
    }

    const fn kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    const fn required(mut self) -> Self {
        self.required = true;
        self
    }

    const fn provider(mut self, provider: Provider) -> Self {
        self.provider = Some(provider);
        self
    }

    const fn hint(mut self, hint: &'static str) -> Self {
        self.hint = Some(hint);
        self
    }
}

const DEFAULT_DATABASE_PATH: &str = if cfg!(target_os = "linux") {
    "~/.local/share/tocca/tocca.sqlite3"
} else if cfg!(windows) {
    r"%LOCALAPPDATA%\tocca\tocca.sqlite3"
} else {
    "~/Library/Application Support/tocca/tocca.sqlite3"
};

const CLI_HINT: &str = "A bare name uses PATH, ~/.local/bin, then Homebrew";

mod meta {
    use crate::settings::{
        DEFAULT_STANDUP_PROMPT, Provider,
        fields::{
            CLI_HINT, DEFAULT_DATABASE_PATH, FieldMeta,
            Kind::{
                List, Number, Prompt, Provider as ProviderKind, ReadOnly, Time, TimeZone, Toggle,
                Weekdays,
            },
            Section::{General, GitHub, Jira, Slack, Standup, Workflow},
        },
    };

    pub const POLL_INTERVAL: FieldMeta =
        FieldMeta::text("poll_interval_seconds", General, "Poll interval", "300")
            .kind(Number)
            .hint("Seconds");
    pub const MENTION_NAMES: FieldMeta =
        FieldMeta::text("mention_names", General, "Mention names", "None")
            .kind(List)
            .hint("Comma-separated. Your GitHub login is always one.");
    pub const DATABASE_PATH: FieldMeta =
        FieldMeta::text("database_path", General, "Database", DEFAULT_DATABASE_PATH)
            .kind(ReadOnly)
            .hint("Edit config.toml and restart tocca to move it");
    pub const JIRA_SITE_URL: FieldMeta = FieldMeta::text(
        "jira.site_url",
        Jira,
        "Site URL",
        "https://example.atlassian.net",
    )
    .required();
    pub const JIRA_ACCOUNT_EMAIL: FieldMeta = FieldMeta::text(
        "jira.account_email",
        Jira,
        "Account email",
        "you@example.com",
    )
    .required();
    pub const JIRA_PROJECT_PREFIXES: FieldMeta =
        FieldMeta::text("jira.project_prefixes", Jira, "Project prefixes", "None")
            .kind(List)
            .hint("Comma-separated");
    pub const JIRA_DONE_WITHIN_DAYS: FieldMeta =
        FieldMeta::text("jira.done_within_days", Jira, "Keep done tickets", "14")
            .kind(Number)
            .hint("Days");
    pub const GITHUB_API_BASE: FieldMeta = FieldMeta::text(
        "github.api_base",
        GitHub,
        "API base",
        "https://api.github.com",
    )
    .hint("Without /graphql");
    pub const GITHUB_ORGANIZATION: FieldMeta = FieldMeta::text(
        "github.organization",
        GitHub,
        "Organization",
        "example-team",
    )
    .required();
    pub const GITHUB_LOGIN: FieldMeta =
        FieldMeta::text("github.login", GitHub, "Login", "your-login").required();
    pub const GITHUB_MERGED_WITHIN_DAYS: FieldMeta = FieldMeta::text(
        "github.merged_within_days",
        GitHub,
        "Keep merged pull requests",
        "14",
    )
    .kind(Number)
    .hint("Days");
    pub const SLACK_API_BASE: FieldMeta =
        FieldMeta::text("slack.api_base", Slack, "API base", "https://slack.com/api");
    pub const SLACK_USER_ID: FieldMeta =
        FieldMeta::text("slack.user_id", Slack, "User ID", "U0123456789").required();
    pub const SLACK_REVIEW_CHANNEL_ID: FieldMeta = FieldMeta::text(
        "slack.review_channel_id",
        Slack,
        "Review channel ID",
        "C0123456789",
    )
    .required();
    pub const SLACK_LOOKBACK_DAYS: FieldMeta =
        FieldMeta::text("slack.lookback_days", Slack, "Lookback", "7")
            .kind(Number)
            .hint("Days");
    pub const SLACK_EXCLUDED_CHANNELS: FieldMeta = FieldMeta::text(
        "slack.excluded_channels",
        Slack,
        "Excluded conversations",
        "None",
    )
    .kind(List)
    .hint("Comma-separated channel names, DM names, or IDs to leave out of tocca");
    pub const REVIEW_STATUS: FieldMeta = FieldMeta::text(
        "workflow.review_status",
        Workflow,
        "Review status",
        "In review",
    );
    pub const AFTER_MERGE_STATUS: FieldMeta = FieldMeta::text(
        "workflow.after_merge_status",
        Workflow,
        "After merge status",
        "QA",
    );
    pub const START_STATUS: FieldMeta = FieldMeta::text(
        "workflow.start_status",
        Workflow,
        "Start status",
        "In Progress",
    );
    pub const STAGING_WORKFLOW: FieldMeta = FieldMeta::text(
        "workflow.staging_workflow",
        Workflow,
        "Staging workflow",
        "Off",
    )
    .hint("GitHub Actions file that deploys to staging. Moves merged tickets on.");
    pub const AUTO_SETTLE_ON_MERGE: FieldMeta =
        FieldMeta::text("auto_settle.on_merge", Workflow, "Settle on merge", "true")
            .kind(Toggle)
            .hint("Once its pull requests merge and its ticket moves on");
    pub const STANDUP_WEEKDAYS: FieldMeta =
        FieldMeta::text("standup.weekdays", Standup, "Days", "monday, thursday")
            .kind(Weekdays)
            .hint("Your usual standups. Each draft can use other times.");
    pub const STANDUP_LOCAL_TIME: FieldMeta =
        FieldMeta::text("standup.local_time", Standup, "Time", "10:00").kind(Time);
    pub const STANDUP_TIME_ZONE: FieldMeta =
        FieldMeta::text("standup.time_zone", Standup, "Time zone", "Europe/Riga").kind(TimeZone);
    pub const STANDUP_PROVIDER: FieldMeta =
        FieldMeta::text("standup.provider", Standup, "Provider", "claude")
            .kind(ProviderKind)
            .hint("Receives text from your inbox to write the draft");
    pub const STANDUP_CLAUDE_PATH: FieldMeta =
        FieldMeta::text("standup.claude_path", Standup, "Claude CLI", "claude")
            .provider(Provider::Claude)
            .hint(CLI_HINT);
    pub const STANDUP_MODEL: FieldMeta =
        FieldMeta::text("standup.model", Standup, "Model", "sonnet").provider(Provider::Claude);
    pub const STANDUP_CODEX_PATH: FieldMeta =
        FieldMeta::text("standup.codex_path", Standup, "Codex CLI", "codex")
            .provider(Provider::Codex)
            .hint(CLI_HINT);
    pub const STANDUP_CODEX_MODEL: FieldMeta =
        FieldMeta::text("standup.codex_model", Standup, "Model", "Codex default")
            .provider(Provider::Codex);
    pub const STANDUP_PROMPT: FieldMeta =
        FieldMeta::text("standup.prompt", Standup, "Prompt", DEFAULT_STANDUP_PROMPT)
            .kind(Prompt)
            .hint("Clear it to use the default");
}

impl Field {
    pub const ALL: [Self; 30] = [
        Self::PollInterval,
        Self::MentionNames,
        Self::DatabasePath,
        Self::JiraSiteUrl,
        Self::JiraAccountEmail,
        Self::JiraProjectPrefixes,
        Self::JiraDoneWithinDays,
        Self::GitHubApiBase,
        Self::GitHubOrganization,
        Self::GitHubLogin,
        Self::GitHubMergedWithinDays,
        Self::SlackApiBase,
        Self::SlackUserId,
        Self::SlackReviewChannelId,
        Self::SlackLookbackDays,
        Self::SlackExcludedChannels,
        Self::ReviewStatus,
        Self::AfterMergeStatus,
        Self::StartStatus,
        Self::StagingWorkflow,
        Self::AutoSettleOnMerge,
        Self::StandupWeekdays,
        Self::StandupLocalTime,
        Self::StandupTimeZone,
        Self::StandupProvider,
        Self::StandupClaudePath,
        Self::StandupModel,
        Self::StandupCodexPath,
        Self::StandupCodexModel,
        Self::StandupPrompt,
    ];

    const fn meta(self) -> FieldMeta {
        match self {
            Self::PollInterval => meta::POLL_INTERVAL,
            Self::MentionNames => meta::MENTION_NAMES,
            Self::DatabasePath => meta::DATABASE_PATH,
            Self::JiraSiteUrl => meta::JIRA_SITE_URL,
            Self::JiraAccountEmail => meta::JIRA_ACCOUNT_EMAIL,
            Self::JiraProjectPrefixes => meta::JIRA_PROJECT_PREFIXES,
            Self::JiraDoneWithinDays => meta::JIRA_DONE_WITHIN_DAYS,
            Self::GitHubApiBase => meta::GITHUB_API_BASE,
            Self::GitHubOrganization => meta::GITHUB_ORGANIZATION,
            Self::GitHubLogin => meta::GITHUB_LOGIN,
            Self::GitHubMergedWithinDays => meta::GITHUB_MERGED_WITHIN_DAYS,
            Self::SlackApiBase => meta::SLACK_API_BASE,
            Self::SlackUserId => meta::SLACK_USER_ID,
            Self::SlackReviewChannelId => meta::SLACK_REVIEW_CHANNEL_ID,
            Self::SlackLookbackDays => meta::SLACK_LOOKBACK_DAYS,
            Self::SlackExcludedChannels => meta::SLACK_EXCLUDED_CHANNELS,
            Self::ReviewStatus => meta::REVIEW_STATUS,
            Self::AfterMergeStatus => meta::AFTER_MERGE_STATUS,
            Self::StartStatus => meta::START_STATUS,
            Self::StagingWorkflow => meta::STAGING_WORKFLOW,
            Self::AutoSettleOnMerge => meta::AUTO_SETTLE_ON_MERGE,
            Self::StandupWeekdays => meta::STANDUP_WEEKDAYS,
            Self::StandupLocalTime => meta::STANDUP_LOCAL_TIME,
            Self::StandupTimeZone => meta::STANDUP_TIME_ZONE,
            Self::StandupProvider => meta::STANDUP_PROVIDER,
            Self::StandupClaudePath => meta::STANDUP_CLAUDE_PATH,
            Self::StandupModel => meta::STANDUP_MODEL,
            Self::StandupCodexPath => meta::STANDUP_CODEX_PATH,
            Self::StandupCodexModel => meta::STANDUP_CODEX_MODEL,
            Self::StandupPrompt => meta::STANDUP_PROMPT,
        }
    }

    /// The setting's dotted name in config.toml, as errors name it
    #[must_use]
    pub const fn key(self) -> &'static str {
        self.meta().key
    }

    /// The field a dotted name such as `standup.weekdays[0]` belongs to
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        let key = key.split_once('[').map_or(key, |(base, _)| base);
        match key {
            "poll_interval_seconds" => Some(Self::PollInterval),
            "mention_names" => Some(Self::MentionNames),
            "database_path" => Some(Self::DatabasePath),
            "jira.site_url" => Some(Self::JiraSiteUrl),
            "jira.account_email" => Some(Self::JiraAccountEmail),
            "jira.project_prefixes" => Some(Self::JiraProjectPrefixes),
            "jira.done_within_days" => Some(Self::JiraDoneWithinDays),
            "github.api_base" => Some(Self::GitHubApiBase),
            "github.organization" => Some(Self::GitHubOrganization),
            "github.login" => Some(Self::GitHubLogin),
            "github.merged_within_days" => Some(Self::GitHubMergedWithinDays),
            "slack.api_base" => Some(Self::SlackApiBase),
            "slack.user_id" => Some(Self::SlackUserId),
            "slack.review_channel_id" => Some(Self::SlackReviewChannelId),
            "slack.lookback_days" => Some(Self::SlackLookbackDays),
            "slack.excluded_channels" => Some(Self::SlackExcludedChannels),
            "workflow.review_status" => Some(Self::ReviewStatus),
            "workflow.after_merge_status" => Some(Self::AfterMergeStatus),
            "workflow.start_status" => Some(Self::StartStatus),
            "workflow.staging_workflow" => Some(Self::StagingWorkflow),
            "auto_settle.on_merge" => Some(Self::AutoSettleOnMerge),
            "standup.weekdays" => Some(Self::StandupWeekdays),
            "standup.local_time" => Some(Self::StandupLocalTime),
            "standup.time_zone" => Some(Self::StandupTimeZone),
            "standup.provider" => Some(Self::StandupProvider),
            "standup.claude_path" => Some(Self::StandupClaudePath),
            "standup.model" => Some(Self::StandupModel),
            "standup.codex_path" => Some(Self::StandupCodexPath),
            "standup.codex_model" => Some(Self::StandupCodexModel),
            "standup.prompt" => Some(Self::StandupPrompt),
            _ => None,
        }
    }

    #[must_use]
    pub const fn section(self) -> Section {
        self.meta().section
    }

    /// The only provider that uses this setting, or `None` when it always
    /// applies
    #[must_use]
    pub const fn provider(self) -> Option<Provider> {
        self.meta().provider
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        self.meta().label
    }

    #[must_use]
    pub const fn kind(self) -> Kind {
        self.meta().kind
    }

    /// The value tocca uses when the setting is unset, or an example for a
    /// required setting
    #[must_use]
    pub const fn placeholder(self) -> &'static str {
        self.meta().placeholder
    }

    /// Whether config.toml must set it
    #[must_use]
    pub const fn required(self) -> bool {
        self.meta().required
    }

    /// A short note under the label, where the label alone is unclear
    #[must_use]
    pub const fn hint(self) -> Option<&'static str> {
        self.meta().hint
    }
}
