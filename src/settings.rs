//! What the Settings screen shows and edits, and the server functions behind
//! it.
//!
//! config.toml stays the source of truth: the server reads it into a
//! [`SettingsForm`] and writes a saved form back in place, so hand edits and
//! comments survive. Tokens go directly to the system credential store one
//! at a time. Only their status comes back.

use crate::api::Inbox;
#[cfg(feature = "server")]
use crate::backend;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How a standup draft reads unless the user writes their own instructions
pub const DEFAULT_STANDUP_PROMPT: &str = include_str!("standup/prompt.md").trim_ascii();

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

    /// The setting's dotted name in config.toml, as errors name it
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::PollInterval => "poll_interval_seconds",
            Self::MentionNames => "mention_names",
            Self::DatabasePath => "database_path",
            Self::JiraSiteUrl => "jira.site_url",
            Self::JiraAccountEmail => "jira.account_email",
            Self::JiraProjectPrefixes => "jira.project_prefixes",
            Self::JiraDoneWithinDays => "jira.done_within_days",
            Self::GitHubApiBase => "github.api_base",
            Self::GitHubOrganization => "github.organization",
            Self::GitHubLogin => "github.login",
            Self::GitHubMergedWithinDays => "github.merged_within_days",
            Self::SlackApiBase => "slack.api_base",
            Self::SlackUserId => "slack.user_id",
            Self::SlackReviewChannelId => "slack.review_channel_id",
            Self::SlackLookbackDays => "slack.lookback_days",
            Self::SlackExcludedChannels => "slack.excluded_channels",
            Self::ReviewStatus => "workflow.review_status",
            Self::AfterMergeStatus => "workflow.after_merge_status",
            Self::StartStatus => "workflow.start_status",
            Self::StagingWorkflow => "workflow.staging_workflow",
            Self::AutoSettleOnMerge => "auto_settle.on_merge",
            Self::StandupWeekdays => "standup.weekdays",
            Self::StandupLocalTime => "standup.local_time",
            Self::StandupTimeZone => "standup.time_zone",
            Self::StandupProvider => "standup.provider",
            Self::StandupClaudePath => "standup.claude_path",
            Self::StandupModel => "standup.model",
            Self::StandupCodexPath => "standup.codex_path",
            Self::StandupCodexModel => "standup.codex_model",
            Self::StandupPrompt => "standup.prompt",
        }
    }

    /// The field a dotted name such as `standup.weekdays[0]` belongs to
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        let key = key.split_once('[').map_or(key, |(base, _)| base);
        Self::ALL.into_iter().find(|field| field.key() == key)
    }

    #[must_use]
    pub const fn section(self) -> Section {
        match self {
            Self::PollInterval | Self::MentionNames | Self::DatabasePath => Section::General,
            Self::JiraSiteUrl
            | Self::JiraAccountEmail
            | Self::JiraProjectPrefixes
            | Self::JiraDoneWithinDays => Section::Jira,
            Self::GitHubApiBase
            | Self::GitHubOrganization
            | Self::GitHubLogin
            | Self::GitHubMergedWithinDays => Section::GitHub,
            Self::SlackApiBase
            | Self::SlackUserId
            | Self::SlackReviewChannelId
            | Self::SlackLookbackDays
            | Self::SlackExcludedChannels => Section::Slack,
            Self::ReviewStatus
            | Self::AfterMergeStatus
            | Self::StartStatus
            | Self::StagingWorkflow
            | Self::AutoSettleOnMerge => Section::Workflow,
            Self::StandupWeekdays
            | Self::StandupLocalTime
            | Self::StandupTimeZone
            | Self::StandupProvider
            | Self::StandupClaudePath
            | Self::StandupModel
            | Self::StandupCodexPath
            | Self::StandupCodexModel
            | Self::StandupPrompt => Section::Standup,
        }
    }

    /// The only provider that uses this setting, or `None` when it always
    /// applies
    #[must_use]
    pub const fn provider(self) -> Option<Provider> {
        match self {
            Self::StandupClaudePath | Self::StandupModel => Some(Provider::Claude),
            Self::StandupCodexPath | Self::StandupCodexModel => Some(Provider::Codex),
            _ => None,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::PollInterval => "Poll interval",
            Self::MentionNames => "Mention names",
            Self::DatabasePath => "Database",
            Self::JiraSiteUrl => "Site URL",
            Self::JiraAccountEmail => "Account email",
            Self::JiraProjectPrefixes => "Project prefixes",
            Self::JiraDoneWithinDays => "Keep done tickets",
            Self::GitHubApiBase | Self::SlackApiBase => "API base",
            Self::GitHubOrganization => "Organization",
            Self::GitHubLogin => "Login",
            Self::GitHubMergedWithinDays => "Keep merged pull requests",
            Self::SlackUserId => "User ID",
            Self::SlackReviewChannelId => "Review channel ID",
            Self::SlackLookbackDays => "Lookback",
            Self::SlackExcludedChannels => "Excluded channels",
            Self::ReviewStatus => "Review status",
            Self::AfterMergeStatus => "After merge status",
            Self::StartStatus => "Start status",
            Self::StagingWorkflow => "Staging workflow",
            Self::AutoSettleOnMerge => "Settle on merge",
            Self::StandupWeekdays => "Days",
            Self::StandupLocalTime => "Time",
            Self::StandupTimeZone => "Time zone",
            Self::StandupProvider => "Provider",
            Self::StandupClaudePath => "Claude CLI",
            Self::StandupCodexPath => "Codex CLI",
            Self::StandupModel | Self::StandupCodexModel => "Model",
            Self::StandupPrompt => "Prompt",
        }
    }

    #[must_use]
    pub const fn kind(self) -> Kind {
        match self {
            Self::PollInterval
            | Self::JiraDoneWithinDays
            | Self::GitHubMergedWithinDays
            | Self::SlackLookbackDays => Kind::Number,
            Self::MentionNames | Self::JiraProjectPrefixes | Self::SlackExcludedChannels => {
                Kind::List
            }
            Self::DatabasePath => Kind::ReadOnly,
            Self::AutoSettleOnMerge => Kind::Toggle,
            Self::StandupWeekdays => Kind::Weekdays,
            Self::StandupLocalTime => Kind::Time,
            Self::StandupTimeZone => Kind::TimeZone,
            Self::StandupProvider => Kind::Provider,
            Self::StandupPrompt => Kind::Prompt,
            _ => Kind::Text,
        }
    }

    /// The value tocca uses when the setting is unset, or an example for a
    /// required setting
    #[must_use]
    pub const fn placeholder(self) -> &'static str {
        match self {
            Self::PollInterval => "300",
            Self::MentionNames | Self::JiraProjectPrefixes | Self::SlackExcludedChannels => "None",
            Self::DatabasePath if cfg!(target_os = "linux") => "~/.local/share/tocca/tocca.sqlite3",
            Self::DatabasePath => "~/Library/Application Support/tocca/tocca.sqlite3",
            Self::JiraSiteUrl => "https://example.atlassian.net",
            Self::JiraAccountEmail => "you@example.com",
            Self::JiraDoneWithinDays | Self::GitHubMergedWithinDays => "14",
            Self::GitHubApiBase => "https://api.github.com",
            Self::GitHubOrganization => "example-team",
            Self::GitHubLogin => "your-login",
            Self::SlackApiBase => "https://slack.com/api",
            Self::SlackUserId => "U0123456789",
            Self::SlackReviewChannelId => "C0123456789",
            Self::SlackLookbackDays => "7",
            Self::ReviewStatus => "In review",
            Self::AfterMergeStatus => "QA",
            Self::StartStatus => "In Progress",
            Self::StagingWorkflow => "Off",
            Self::AutoSettleOnMerge => "true",
            Self::StandupWeekdays => "monday, thursday",
            Self::StandupLocalTime => "10:00",
            Self::StandupTimeZone => "Europe/Riga",
            Self::StandupProvider | Self::StandupClaudePath => "claude",
            Self::StandupModel => "sonnet",
            Self::StandupCodexPath => "codex",
            Self::StandupCodexModel => "Codex default",
            Self::StandupPrompt => DEFAULT_STANDUP_PROMPT,
        }
    }

    /// Whether config.toml must set it
    #[must_use]
    pub const fn required(self) -> bool {
        matches!(
            self,
            Self::JiraSiteUrl
                | Self::JiraAccountEmail
                | Self::GitHubOrganization
                | Self::GitHubLogin
                | Self::SlackUserId
                | Self::SlackReviewChannelId
        )
    }

    /// A short note under the label, where the label alone is unclear
    #[must_use]
    pub const fn hint(self) -> Option<&'static str> {
        match self {
            Self::PollInterval => Some("Seconds"),
            Self::MentionNames => Some("Comma-separated. Your GitHub login is always one."),
            Self::DatabasePath => Some("Edit config.toml and restart tocca to move it"),
            Self::JiraProjectPrefixes => Some("Comma-separated"),
            Self::JiraDoneWithinDays | Self::GitHubMergedWithinDays | Self::SlackLookbackDays => {
                Some("Days")
            }
            Self::GitHubApiBase => Some("Without /graphql"),
            Self::SlackExcludedChannels => {
                Some("Comma-separated names or IDs to leave out of tocca")
            }
            Self::StagingWorkflow => {
                Some("GitHub Actions file that deploys to staging. Moves merged tickets on.")
            }
            Self::AutoSettleOnMerge => Some("Once its pull requests merge and its ticket moves on"),
            Self::StandupWeekdays => Some("Your usual standups. Each draft can use other times."),
            Self::StandupProvider => Some("Receives text from your inbox to write the draft"),
            Self::StandupPrompt => Some("Clear it to use the default"),
            Self::StandupClaudePath | Self::StandupCodexPath => {
                Some("A bare name uses PATH, ~/.local/bin, then Homebrew")
            }
            _ => None,
        }
    }
}

/// Every setting as text, keyed by field. An empty or missing value leaves
/// the setting unset, so tocca uses its default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsForm(pub BTreeMap<Field, String>);

impl SettingsForm {
    #[must_use]
    pub fn get(&self, field: Field) -> &str {
        self.0.get(&field).map_or("", String::as_str)
    }

    pub fn set(&mut self, field: Field, value: String) {
        self.0.insert(field, value);
    }
}

/// The command-line agent that drafts standups
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[default]
    Claude,
    Codex,
}

impl Provider {
    pub const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    /// The provider's name in config.toml
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|provider| provider.key() == key)
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
        }
    }
}

/// A source with a token
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Service {
    Jira,
    GitHub,
    Slack,
}

impl Service {
    pub const ALL: [Self; 3] = [Self::Jira, Self::GitHub, Self::Slack];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Jira => "Jira",
            Self::GitHub => "GitHub",
            Self::Slack => "Slack",
        }
    }

    /// What the source calls its token
    #[must_use]
    pub const fn token_label(self) -> &'static str {
        match self {
            Self::Jira => "API token",
            Self::GitHub => "Personal access token",
            Self::Slack => "User token",
        }
    }
}

/// Whether a source's token is in the credential store. The token itself never
/// leaves the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TokenState {
    Set,
    Missing,
    /// The credential store could not be read, or holds a malformed token
    Unreadable(String),
}

/// A problem with one setting, or with the file as a whole for `None`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldError {
    pub field: Option<Field>,
    pub message: String,
}

/// config.toml as the Settings screen shows it
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsView {
    /// The file's settings, or an empty form when it does not exist yet
    pub form: SettingsForm,
    /// Identifies the file's contents when they were read, `None` when the
    /// file did not exist. A save is refused when the file changed since.
    pub revision: Option<u64>,
    /// Where config.toml lives
    pub path: String,
    /// The database the running app uses
    pub database_path: String,
    /// Jira, GitHub, and Slack, in that order
    pub tokens: Vec<(Service, TokenState)>,
    /// What is wrong with the file as it is
    pub problems: Vec<FieldError>,
    /// Known IANA time zone names, for suggestions
    pub time_zones: Vec<String>,
    /// Settings that apply only after tocca restarts
    pub restart: Vec<String>,
}

impl SettingsView {
    #[must_use]
    pub fn token(&self, service: Service) -> TokenState {
        self.tokens
            .iter()
            .find(|(known, _)| *known == service)
            .map_or(TokenState::Missing, |(_, state)| state.clone())
    }
}

/// What saving the form did
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Saved {
    /// Written and applied; the inbox comes from the restarted sources
    Applied {
        view: Box<SettingsView>,
        inbox: Inbox,
    },
    /// Nothing was written
    Invalid(Vec<FieldError>),
    /// config.toml changed on disk since the screen read it, so nothing was
    /// written
    Changed,
}

/// A token that was stored, with the inbox from the restarted sources
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenSaved {
    pub state: TokenState,
    pub inbox: Inbox,
}

/// config.toml, the token states, and where the database is
///
/// # Errors
///
/// Fails when the server cannot be reached from a client-only build.
#[get("/api/settings")]
pub async fn settings() -> Result<SettingsView, ServerFnError> {
    Ok(backend::settings::view().await)
}

/// Every problem `form` would have once saved
///
/// # Errors
///
/// Fails when config.toml cannot be read.
// The server body reads one small file synchronously.
#[allow(clippy::unused_async)]
#[post("/api/settings/check")]
pub async fn check_settings(form: SettingsForm) -> Result<Vec<FieldError>, ServerFnError> {
    backend::settings::check(&form).map_err(ServerFnError::new)
}

/// Writes `form` into config.toml, read at `revision`, and restarts the
/// sources with it
///
/// # Errors
///
/// Fails when config.toml cannot be read or written.
#[post("/api/settings/save")]
pub async fn save_settings(
    revision: Option<u64>,
    form: SettingsForm,
) -> Result<Saved, ServerFnError> {
    backend::settings::save(revision, &form)
        .await
        .map_err(ServerFnError::new)
}

/// Stores `token` for `service` in the system credential store and restarts the
/// sources with it
///
/// # Errors
///
/// Fails for a malformed token or when the store refuses it. The message
/// never includes the token.
#[post("/api/settings/token")]
pub async fn store_token(service: Service, token: String) -> Result<TokenSaved, ServerFnError> {
    backend::settings::store_token(service, token)
        .await
        .map_err(ServerFnError::new)
}

/// Signs in to `service` with its stored token and the connection settings
/// in `form`, saved or not, through one read-only request. Returns who it
/// signed in as.
///
/// # Errors
///
/// Fails when the settings are invalid, the token is missing, or the source
/// refuses the request.
#[post("/api/settings/test")]
pub async fn test_connection(
    service: Service,
    form: SettingsForm,
) -> Result<String, ServerFnError> {
    backend::settings::test_connection(service, &form)
        .await
        .map_err(ServerFnError::new)
}
