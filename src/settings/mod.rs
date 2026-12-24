//! What the Settings screen shows and edits, and the server functions behind
//! it.
//!
//! config.toml stays the source of truth: the server reads it into a
//! [`SettingsForm`] and writes a saved form back in place, so hand edits and
//! comments survive. Tokens go directly to the system credential store one
//! at a time. Only their status comes back.

mod fields;

use crate::api::Inbox;
#[cfg(feature = "server")]
use crate::backend;
pub use crate::settings::fields::{Field, Kind, Section};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How a standup draft reads unless the user writes their own instructions
pub const DEFAULT_STANDUP_PROMPT: &str = include_str!("../standup/prompt.md").trim_ascii();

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
