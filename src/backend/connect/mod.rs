mod sources;
#[cfg(test)]
mod tests;

use crate::{
    backend::{
        AttachmentImages, Backend, FIXTURES_VAR, Live,
        connect::sources::{github_source, jira_client, jira_source, slack_source},
        with_credentials,
    },
    config::{Config, ConfigError, SecretError, SecretStore, SecretToken, TokenKind},
    store::Store,
    sync::{PollConfig, SyncService},
};
use dioxus::logger::tracing::{error, info, warn};
use reqwest::{Client, redirect::Policy};
use std::{
    env, io,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

/// Per-request timeout shared by every external source client
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// Loads the config and the stored tokens, connects, and starts polling, as
/// backend `generation`
pub async fn start(generation: u64) -> Backend {
    if fixtures() {
        info!("Showing fixture threads");
        return Backend::Fixtures;
    }
    let config = match Config::load(None) {
        Ok(config) => config,
        Err(error) => return needs_config(&error, generation),
    };
    let poll = PollConfig::new(config.poll_interval);
    connect_with(config, read_tokens().await, None, generation)
        .await
        .start_polling(poll)
}

/// Builds backend `generation` to replace `old` from the config file and
/// the stored tokens as they are now, keeping `old`'s store open
///
/// # Errors
///
/// Returns why the config file cannot be loaded when `old` is live; a
/// backend that already has no config is replaced by one that says why.
pub async fn restart(old: Arc<Backend>, generation: u64) -> Result<Backend, String> {
    if fixtures() {
        return Ok(Backend::Fixtures);
    }
    rebuild(&old, generation, Config::load(None), read_tokens().await).await
}

/// [`restart`] from `config` as loaded and the `tokens` read
async fn rebuild(
    old: &Backend,
    generation: u64,
    config: Result<Config, ConfigError>,
    tokens: Tokens,
) -> Result<Backend, String> {
    info!(generation, "Restarting with the saved settings");
    let mut config = match config {
        Ok(config) => config,
        Err(error) if matches!(old, Backend::Live(_)) => {
            warn!(
                generation,
                problem = %config_category(&error),
                "Could not load the config; the running backend stays"
            );
            return Err(config_problem(&error));
        }
        Err(error) => return Ok(needs_config(&error, generation)),
    };
    // The old backend stops polling first. Were it still refreshing, it
    // could write older source data after the new backend reads the store.
    old.finish_polling().await;
    let mut moved = None;
    let store = match old {
        Backend::Live(live) => {
            if live.database_path != config.database_path {
                info!(
                    generation,
                    "The database moved; it takes effect after a restart"
                );
                moved = Some(format!(
                    "Restart tocca to use the database at {}",
                    config.database_path.display()
                ));
                config.database_path.clone_from(&live.database_path);
            }
            Some(live.store.clone())
        }
        Backend::Unavailable { .. } | Backend::Fixtures => None,
    };
    let poll = PollConfig::new(config.poll_interval);
    let mut backend = connect_with(config, tokens, store, generation).await;
    if let (Backend::Live(live), Some(moved)) = (&mut backend, moved) {
        live.setup.push(moved);
    }
    Ok(backend.start_polling(poll))
}

fn fixtures() -> bool {
    cfg!(debug_assertions) && env::var_os(FIXTURES_VAR).is_some()
}

fn needs_config(error: &ConfigError, generation: u64) -> Backend {
    warn!(
        generation,
        problem = %config_category(error),
        "Could not load the config; no source will sync until Settings fixes it"
    );
    Backend::Unavailable {
        setup: vec![config_problem(error)],
        needs_config: true,
        generation,
    }
}

/// The tokens in this platform's credential store
async fn read_tokens() -> Tokens {
    match with_credentials(|store| Ok(Tokens::read(store))).await {
        Ok(tokens) => tokens,
        Err(error) => {
            warn!(
                problem = %error.category(),
                "Could not open the credential store; no source will sync"
            );
            Tokens::unavailable(&error.to_string())
        }
    }
}

/// Why the config file could not be loaded, without its path or contents
fn config_category(error: &ConfigError) -> &'static str {
    match error {
        ConfigError::HomeDirectory { .. } => "no_home_directory",
        ConfigError::Read { source, .. } if source.kind() == io::ErrorKind::NotFound => "missing",
        ConfigError::Read { .. } => "unreadable",
        ConfigError::Syntax { .. } => "syntax",
        ConfigError::Field { .. } => "invalid_field",
    }
}

/// A setup message for a config file that could not be loaded
fn config_problem(error: &ConfigError) -> String {
    match error {
        ConfigError::Read { path, source } if source.kind() == io::ErrorKind::NotFound => {
            format!(
                "No config file at {}. Fill in Settings to create it",
                path.display()
            )
        }
        ConfigError::Read { source, .. } => format!("{error}: {source}"),
        _ => format!("{error}. Fix it in Settings"),
    }
}

/// Source tokens read from a [`SecretStore`], and why any are missing
///
/// Only the tokens and setup messages cross threads.
#[derive(Debug, Default)]
pub struct Tokens {
    jira: Option<SecretToken>,
    github: Option<SecretToken>,
    slack: Option<SecretToken>,
    problems: Vec<String>,
}

impl Tokens {
    /// Reads each source's token; a missing or invalid one becomes a problem
    #[must_use]
    pub fn read(store: &dyn SecretStore) -> Self {
        let mut problems = Vec::new();
        let mut read = |kind| {
            store
                .read(kind)
                .map_err(|error: SecretError| {
                    log_token_problem(kind, &error);
                    problems.push(capitalize(&error.to_string()));
                })
                .ok()
        };
        let jira = read(TokenKind::Jira);
        let github = read(TokenKind::GitHub);
        let slack = read(TokenKind::Slack);
        Self {
            jira,
            github,
            slack,
            problems,
        }
    }

    /// No tokens, because the store itself could not be opened
    #[must_use]
    pub fn unavailable(reason: &str) -> Self {
        Self {
            problems: vec![capitalize(reason)],
            ..Self::default()
        }
    }
}

fn log_token_problem(kind: TokenKind, error: &SecretError) {
    if matches!(error, SecretError::Missing { .. }) {
        info!(source = %kind, "No token; this source will not sync");
    } else {
        warn!(
            source = %kind,
            problem = %error.category(),
            "Could not read the token; this source will not sync"
        );
    }
}

/// Opens the store and builds the sync service for every source with a token
///
/// Never fails: problems become setup messages, and only a store that cannot
/// be opened or loaded leaves the backend [`Backend::Unavailable`]. Polling is
/// not started here.
pub async fn connect(config: Config, tokens: Tokens) -> Backend {
    connect_with(config, tokens, None, 0).await
}

/// [`connect`] as backend `generation`, reusing `store` when given
async fn connect_with(
    config: Config,
    tokens: Tokens,
    store: Option<Store>,
    generation: u64,
) -> Backend {
    let Tokens {
        jira,
        github,
        slack,
        mut problems,
    } = tokens;
    let opened = match store {
        Some(store) => Ok(store),
        None => Store::open(&config.database_path).await,
    };
    let store = match opened {
        Ok(store) => store,
        Err(error) => {
            error!(generation, store_error = %error.category(), "Could not open the database");
            problems.push(format!(
                "Could not open the database at {}: {error}",
                config.database_path.display()
            ));
            return Backend::Unavailable {
                setup: problems,
                needs_config: false,
                generation,
            };
        }
    };
    let mut attachments = None;
    let mut builder = SyncService::builder(store.clone())
        .jira_projects(config.jira.project_prefixes.iter().cloned())
        .workflow(config.workflow.clone())
        .auto_settle_on_merge(config.auto_settle.on_merge);
    if jira.is_some() || github.is_some() || slack.is_some() {
        match shared_http_client() {
            Ok(http) => {
                if let Some(token) = jira {
                    builder = builder.with_jira(jira_source(http.clone(), &config.jira, &token));
                    // Attachment ids are per site
                    let cache = config
                        .database_path
                        .parent()
                        .unwrap_or_else(|| Path::new("."))
                        .join("attachments")
                        .join(config.jira.site_url.host_str().unwrap_or("jira"));
                    attachments = Some(Box::new(AttachmentImages::new(
                        jira_client(http.clone(), &config.jira, &token),
                        cache,
                    )));
                }
                if let Some(token) = github {
                    match github_source(http.clone(), &config, &token) {
                        Ok(source) => builder = builder.with_github(source),
                        Err(error) => problems.push(format!("Could not set up GitHub: {error}")),
                    }
                }
                if let Some(token) = slack {
                    builder = builder.with_slack_action_source(slack_source(http, &config, &token));
                }
            }
            Err(error) => {
                error!("Could not set up the HTTP client; no source will sync");
                problems.push(format!("Could not set up the HTTP client: {error}"));
            }
        }
    }
    match builder.build().await {
        Ok(service) => {
            info!(
                generation,
                sources = ?service.configured_sources(),
                setup_problems = problems.len(),
                "Backend ready"
            );
            Backend::Live(Live {
                service,
                store,
                database_path: config.database_path,
                setup: problems,
                standup: Box::new(config.standup),
                mention_names: config.mention_names,
                attachments,
                polling: Mutex::default(),
                generation,
            })
        }
        Err(error) => {
            error!(generation, failure = %error.failure_kind(), "Could not load the inbox");
            problems.push(format!("Could not load the inbox: {error}"));
            Backend::Unavailable {
                setup: problems,
                needs_config: false,
                generation,
            }
        }
    }
}

pub(super) fn shared_http_client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .user_agent("tocca")
        .redirect(Policy::none())
        .timeout(HTTP_TIMEOUT)
        .build()
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}
