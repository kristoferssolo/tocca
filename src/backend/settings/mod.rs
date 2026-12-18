//! Settings reads and writes config.toml through [`ConfigFile`] and tokens
//! through the platform credential store. Changes restart the backend.

#[cfg(test)]
mod tests;

use crate::{
    backend::{self, capitalize, connect::shared_http_client, with_credentials},
    config::{
        Config, ConfigError, ConfigFile, SaveError, SecretError, SecretStore, SecretToken,
        TokenKind, default_database_path, field_error,
    },
    settings::{
        Field, FieldError, Saved, Service, SettingsForm, SettingsView, TokenSaved, TokenState,
    },
    sources::{
        github::{GitHubClient, GitHubError},
        jira::{JiraClient, JiraError},
        slack::{SlackClient, SlackError},
    },
};
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};
use thiserror::Error;
use zeroize::Zeroizing;

/// Why a settings request failed
#[derive(Debug, Error)]
pub enum SettingsError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Save(#[from] SaveError),
    #[error(transparent)]
    Secret(#[from] SecretError),
    #[error("Saved, but tocca could not restart with it: {0}")]
    Restart(String),
    #[error("Fix the highlighted settings first")]
    Invalid,
    #[error("Signed in as {signed_in}, but {setting} is {configured}")]
    Mismatch {
        signed_in: String,
        setting: &'static str,
        configured: String,
    },
    #[error("could not set up the HTTP client")]
    Http(#[from] reqwest::Error),
    #[error(transparent)]
    Jira(#[from] JiraError),
    #[error(transparent)]
    GitHub(#[from] GitHubError),
    #[error(transparent)]
    Slack(#[from] SlackError),
}

const fn token_kind(service: Service) -> TokenKind {
    match service {
        Service::Jira => TokenKind::Jira,
        Service::GitHub => TokenKind::GitHub,
        Service::Slack => TokenKind::Slack,
    }
}

/// config.toml, the token states, and where the database is
pub async fn view() -> SettingsView {
    let running = backend::shared().await;
    let path = match Config::default_path() {
        Ok(path) => path,
        Err(error) => return unreadable(&error),
    };
    let tokens = with_credentials(|store| Ok(token_states(store)))
        .await
        .unwrap_or_else(|error| unreadable_tokens(&error));
    view_of(&path, tokens, running.database_path())
}

/// A view with no settings that says why
fn unreadable(error: &ConfigError) -> SettingsView {
    SettingsView {
        form: SettingsForm::default(),
        revision: None,
        path: String::new(),
        database_path: String::new(),
        tokens: Vec::new(),
        problems: vec![field_error(error)],
        time_zones: Vec::new(),
        restart: Vec::new(),
    }
}

/// The settings at `path` while the app runs on the database at `running`
fn view_of(
    path: &Path,
    tokens: Vec<(Service, TokenState)>,
    running: Option<&Path>,
) -> SettingsView {
    let (form, revision, problems, configured) = match ConfigFile::read(path) {
        Err(error) => (
            SettingsForm::default(),
            None,
            vec![field_error(&error)],
            None,
        ),
        Ok(file) => match file.form() {
            Err(error) => (
                SettingsForm::default(),
                file.revision(),
                vec![field_error(&error)],
                None,
            ),
            Ok(form) => {
                // The file as written, not the form, which already reads a
                // value of the wrong type as the one it should be.
                let (problems, configured) = match file.check() {
                    Ok(config) => (Vec::new(), Some(config.database_path)),
                    // A file that does not exist yet has nothing wrong with it.
                    Err(_) if !file.exists() => (Vec::new(), None),
                    Err(problems) => (problems, None),
                };
                (form, file.revision(), problems, configured)
            }
        },
    };
    let restart = match (running, &configured) {
        (Some(running), Some(configured)) if running != configured => vec![format!(
            "Restart tocca to use the database at {}",
            configured.display()
        )],
        _ => Vec::new(),
    };
    let database_path = running.map(Path::to_path_buf).or(configured).map_or_else(
        || {
            let raw = form.get(Field::DatabasePath);
            if raw.is_empty() {
                default_database_path().map_or_else(
                    |_| Field::DatabasePath.placeholder().to_owned(),
                    |path| path.display().to_string(),
                )
            } else {
                raw.to_owned()
            }
        },
        |path| path.display().to_string(),
    );
    SettingsView {
        form,
        revision,
        path: path.display().to_string(),
        database_path,
        tokens,
        problems,
        time_zones: time_zones(),
        restart,
    }
}

fn message(error: &impl ToString) -> FieldError {
    FieldError {
        field: None,
        message: error.to_string(),
    }
}

fn time_zones() -> Vec<String> {
    static NAMES: OnceLock<Vec<String>> = OnceLock::new();
    NAMES
        .get_or_init(|| {
            let mut names = jiff::tz::db()
                .available()
                .map(|name| name.to_string())
                .collect::<Vec<_>>();
            names.sort_unstable();
            names
        })
        .clone()
}

/// Whether each source's token is in `store`, without passing any on
fn token_states(store: &dyn SecretStore) -> Vec<(Service, TokenState)> {
    Service::ALL
        .into_iter()
        .map(|service| (service, token_state(store, service)))
        .collect()
}

fn unreadable_tokens(error: &SecretError) -> Vec<(Service, TokenState)> {
    let state = TokenState::Unreadable(capitalize(&error.to_string()));
    Service::ALL
        .into_iter()
        .map(|service| (service, state.clone()))
        .collect()
}

fn token_state(store: &dyn SecretStore, service: Service) -> TokenState {
    match store.read(token_kind(service)) {
        Ok(_) => TokenState::Set,
        Err(SecretError::Missing { .. }) => TokenState::Missing,
        Err(error) => TokenState::Unreadable(capitalize(&error.to_string())),
    }
}

fn config_path() -> Result<PathBuf, SettingsError> {
    Ok(Config::default_path()?)
}

/// Every problem `form` would have once saved
///
/// # Errors
///
/// Fails when config.toml cannot be read.
pub fn check(form: &SettingsForm) -> Result<Vec<FieldError>, SettingsError> {
    let file = ConfigFile::read(&config_path()?)?;
    Ok(match file.apply(form) {
        Ok(_) => Vec::new(),
        Err(SaveError::Invalid(problems)) => problems,
        Err(other) => vec![message(&other)],
    })
}

/// Writes `form` into config.toml when it still matches `revision`, then
/// restarts the backend with it
///
/// # Errors
///
/// Fails when config.toml cannot be read or written, or when the backend
/// cannot restart with the saved file.
pub async fn save(revision: Option<u64>, form: &SettingsForm) -> Result<Saved, SettingsError> {
    match ConfigFile::save(&config_path()?, revision, form) {
        Ok(_) => {}
        Err(SaveError::Invalid(problems)) => return Ok(Saved::Invalid(problems)),
        Err(SaveError::Changed) => return Ok(Saved::Changed),
        Err(other) => return Err(other.into()),
    }
    let inbox = backend::restart().await.map_err(SettingsError::Restart)?;
    Ok(Saved::Applied {
        view: Box::new(view().await),
        inbox,
    })
}

/// Stores `token` for `service` in the platform credential store, then
/// restarts the backend so the source picks it up
///
/// # Errors
///
/// Fails for a malformed token or when the store refuses it. Messages never
/// include the token.
pub async fn store_token(service: Service, token: String) -> Result<TokenSaved, SettingsError> {
    let token = Zeroizing::new(token);
    let state = with_credentials(move |store| store_in(store, service, &token)).await?;
    // A config file broken by hand keeps the running backend, which picks
    // the token up on the next successful restart.
    let inbox = match backend::restart().await {
        Ok(inbox) => inbox,
        Err(_) => backend::shared().await.inbox(),
    };
    Ok(TokenSaved { state, inbox })
}

fn store_in(
    store: &dyn SecretStore,
    service: Service,
    token: &Zeroizing<String>,
) -> Result<TokenState, SecretError> {
    let token = SecretToken::new(token_kind(service), token.trim().to_owned())?;
    store.write(&token)?;
    Ok(token_state(store, service))
}

/// Signs in to `service` with its stored token and the connection settings
/// in `form`, through one read-only request
///
/// # Errors
///
/// Fails when the form has problems, the token is missing, the source
/// refuses the request, or it signs in as someone other than the settings
/// name.
pub async fn test_connection(
    service: Service,
    form: &SettingsForm,
) -> Result<String, SettingsError> {
    let file = ConfigFile::read(&config_path()?)?;
    let config = match file.apply(form) {
        Ok((_, config)) => config,
        Err(SaveError::Invalid(_)) => return Err(SettingsError::Invalid),
        Err(other) => return Err(other.into()),
    };
    let token = with_credentials(move |store| store.read(token_kind(service))).await?;
    probe(service, &config, &token).await
}

/// One cheap read-only request to `service` as `token`
async fn probe(
    service: Service,
    config: &Config,
    token: &SecretToken,
) -> Result<String, SettingsError> {
    let http = shared_http_client()?;
    let signed_in = match service {
        Service::Jira => {
            let jira = &config.jira;
            JiraClient::with_http_client(
                http,
                &jira.site_url,
                &jira.account_email,
                token.expose_secret(),
            )
            .signed_in_as()
            .await?
        }
        Service::GitHub => {
            let github = &config.github;
            let login = GitHubClient::from_owned_config_with_http_client(
                http,
                token.expose_secret(),
                github.api_base.as_str(),
                github.organization.clone(),
                github.login.clone(),
                Vec::new(),
            )?
            .signed_in_as()
            .await?;
            if !login.eq_ignore_ascii_case(&github.login) {
                return Err(SettingsError::Mismatch {
                    signed_in: login,
                    setting: "Login",
                    configured: github.login.clone(),
                });
            }
            login
        }
        Service::Slack => {
            let slack = &config.slack;
            let (user, user_id) = SlackClient::with_http_client(
                http,
                &slack.api_base,
                token.expose_secret(),
                slack.user_id.clone(),
                Vec::new(),
                Duration::ZERO,
            )
            .signed_in_as()
            .await?;
            if user_id != slack.user_id {
                return Err(SettingsError::Mismatch {
                    signed_in: format!("{user} ({user_id})"),
                    setting: "User ID",
                    configured: slack.user_id.clone(),
                });
            }
            user
        }
    };
    Ok(format!("Signed in as {signed_in}"))
}
