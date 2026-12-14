#[cfg(target_os = "macos")]
use crate::config::LoginKeychain;
use crate::{
    backend::{AttachmentImages, Backend, FIXTURES_VAR, Live},
    config::{
        Config, ConfigError, GitHubConfig, JiraConfig, SecretError, SecretStore, SecretToken,
        SlackConfig, TokenKind,
    },
    sources::{
        github::GitHubError,
        jira::JiraClient,
        slack::{SlackClient, SlackSource},
    },
    store::Store,
    sync::{GitHubSource, GitHubSourceConfig, JiraSource, PollConfig, SyncService},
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

/// Loads the config and Keychain, connects, and starts polling, as backend
/// `generation`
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
    connect_with(config, read_keychain(), None, generation)
        .await
        .start_polling(poll)
}

/// Builds backend `generation` to replace `old` from the config file and
/// the Keychain as they are now, keeping `old`'s store open
///
/// # Errors
///
/// Returns why the config file cannot be loaded when `old` is live; a
/// backend that already has no config is replaced by one that says why.
pub async fn restart(old: Arc<Backend>, generation: u64) -> Result<Backend, String> {
    if fixtures() {
        return Ok(Backend::Fixtures);
    }
    rebuild(&old, generation, Config::load(None), read_keychain()).await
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

#[cfg(target_os = "macos")]
fn read_keychain() -> Tokens {
    match LoginKeychain::open() {
        Ok(keychain) => Tokens::read(&keychain),
        Err(error) => {
            warn!(
                problem = %error.category(),
                "Could not open the login Keychain; no source will sync"
            );
            Tokens::unavailable(&error.to_string())
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn read_keychain() -> Tokens {
    Tokens::unavailable("tokens are stored in the macOS login Keychain")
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
/// Tokens are read before anything awaits, so the store itself never has to
/// cross threads.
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
                standup: config.standup,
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

fn jira_source(http: Client, config: &JiraConfig, token: &SecretToken) -> JiraSource {
    JiraSource::new(jira_client(http, config, token), config.done_within_days)
}

fn jira_client(http: Client, config: &JiraConfig, token: &SecretToken) -> JiraClient {
    JiraClient::with_http_client(
        http,
        &config.site_url,
        &config.account_email,
        token.expose_secret(),
    )
}

fn github_source(
    http: Client,
    config: &Config,
    token: &SecretToken,
) -> Result<GitHubSource, GitHubError> {
    let GitHubConfig {
        api_base,
        organization,
        login,
        merged_within_days,
    } = &config.github;
    GitHubSource::with_http_client(
        http,
        GitHubSourceConfig {
            token: token.expose_secret().to_owned(),
            api_base: api_base.to_string(),
            organization: organization.clone(),
            login: login.clone(),
            ticket_projects: config.jira.project_prefixes.clone(),
            merged_within_days: *merged_within_days,
            staging_workflow: config.staging_workflow.clone(),
        },
    )
    .inspect_err(|error| {
        warn!(
            failure = %error.failure_kind(),
            "Could not set up GitHub; it will not sync"
        );
    })
}

fn slack_source(http: Client, config: &Config, token: &SecretToken) -> SlackSource {
    let SlackConfig {
        api_base,
        user_id,
        review_channel_id,
        lookback_days,
    } = &config.slack;
    let lookback = Duration::from_hours(u64::from(*lookback_days).saturating_mul(24));
    let client = SlackClient::with_http_client(
        http,
        api_base,
        token.expose_secret(),
        user_id.clone(),
        config.jira.project_prefixes.clone(),
        lookback,
    );
    SlackSource::new(client, review_channel_id.clone())
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{
            ChannelKind, Checks, Context, Discussion, Message, Person, PrRole, PrState,
            PullRequest, Relations, ReviewDecision, SlackThread, Staging, StatusCategory, Ticket,
            TicketKey,
        },
        store::Source,
    };
    use claims::{assert_err, assert_ok, assert_some};
    use jiff::Timestamp;
    use reqwest::Url;
    use rstest::{fixture, rstest};
    use serde_json::json;
    use std::{assert_matches, collections::HashMap, fs, path::Path, time::Instant};
    use tempfile::{TempDir, tempdir};
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path},
    };

    struct MemorySecrets(HashMap<TokenKind, &'static str>);

    impl SecretStore for MemorySecrets {
        fn read(&self, kind: TokenKind) -> Result<SecretToken, SecretError> {
            let value = self.0.get(&kind).ok_or(SecretError::Missing { kind })?;
            SecretToken::new(kind, (*value).to_owned())
        }

        fn write(&self, _token: &SecretToken) -> Result<(), SecretError> {
            Ok(())
        }
    }

    #[fixture]
    fn temp() -> TempDir {
        assert_ok!(tempdir())
    }

    fn config(database_path: &Path) -> Config {
        let example =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config/minimal.toml");
        let mut config = assert_ok!(Config::load(Some(&example)));
        database_path.clone_into(&mut config.database_path);
        config
    }

    fn secrets(tokens: &[(TokenKind, &'static str)]) -> MemorySecrets {
        MemorySecrets(tokens.iter().copied().collect())
    }

    fn live(backend: Backend) -> Live {
        let Backend::Live(live) = backend else {
            panic!("expected a live backend, got {backend:?}");
        };
        live
    }

    #[rstest]
    #[tokio::test]
    async fn missing_tokens_leave_their_sources_unconfigured(temp: TempDir) {
        let tokens = Tokens::read(&secrets(&[(TokenKind::GitHub, "github-fixture")]));
        let live = live(connect(config(&temp.path().join("tocca.sqlite3")), tokens).await);

        assert_eq!(live.service.configured_sources(), [Source::GitHub]);
        assert_eq!(
            live.setup,
            [
                "The jira token is missing. Add it in Settings or run `tocca auth jira`",
                "The slack token is missing. Add it in Settings or run `tocca auth slack`",
            ]
        );
    }

    #[rstest]
    #[tokio::test]
    async fn tokens_configure_every_source(temp: TempDir) {
        let tokens = Tokens::read(&secrets(&[
            (TokenKind::Jira, "jira-fixture"),
            (TokenKind::GitHub, "github-fixture"),
            (TokenKind::Slack, "xoxp-fixture"),
        ]));
        let live = live(connect(config(&temp.path().join("tocca.sqlite3")), tokens).await);

        let configured = live.service.configured_sources();
        assert!(configured.contains(&Source::Jira), "{configured:?}");
        assert!(configured.contains(&Source::GitHub), "{configured:?}");
        assert!(configured.contains(&Source::Slack), "{configured:?}");
        assert_eq!(live.setup, Vec::<String>::new());
    }

    #[rstest]
    #[tokio::test]
    async fn an_unreadable_keychain_still_opens_the_inbox(temp: TempDir) {
        let tokens = Tokens::unavailable("could not open the login Keychain");
        let live = live(connect(config(&temp.path().join("tocca.sqlite3")), tokens).await);

        assert_eq!(live.service.configured_sources(), []);
        assert_eq!(live.setup, ["Could not open the login Keychain"]);
    }

    #[rstest]
    #[tokio::test]
    async fn a_database_that_cannot_open_is_a_setup_problem(temp: TempDir) {
        let blocker = temp.path().join("file");
        assert_ok!(fs::write(&blocker, ""));
        let tokens = Tokens::read(&secrets(&[]));

        let backend = connect(config(&blocker.join("tocca.sqlite3")), tokens).await;

        assert_matches!(&backend, Backend::Unavailable { setup, .. }
            if assert_some!(setup.last()).starts_with("Could not open the database at "));
    }

    /// The Jira token is missing, GitHub's is malformed, and Slack's cannot
    /// be read
    struct BrokenSecrets;

    impl SecretStore for BrokenSecrets {
        fn read(&self, kind: TokenKind) -> Result<SecretToken, SecretError> {
            Err(match kind {
                TokenKind::Jira => SecretError::Missing { kind },
                TokenKind::GitHub => SecretError::InvalidToken {
                    kind,
                    reason: "SECRET-REASON-MARKER",
                },
                TokenKind::Slack => SecretError::Input {
                    kind,
                    source: io::Error::other("SECRET-DETAIL-MARKER"),
                },
            })
        }

        fn write(&self, _token: &SecretToken) -> Result<(), SecretError> {
            Ok(())
        }
    }

    #[rstest]
    #[tokio::test]
    async fn startup_problems_log_their_kind_without_tokens_or_paths(temp: TempDir) {
        let (_guard, logs) = crate::logging::capture();
        let blocker = temp.path().join("SECRET-PATH-MARKER");
        assert_ok!(fs::write(&blocker, ""));

        let tokens = Tokens::read(&BrokenSecrets);
        let backend = connect(config(&blocker.join("tocca.sqlite3")), tokens).await;

        assert_matches!(backend, Backend::Unavailable { .. });
        for expected in [
            "INFO tocca::backend::connect: No token; this source will not sync source=jira",
            "Could not read the token; this source will not sync source=github problem=invalid_token",
            "Could not read the token; this source will not sync source=slack problem=input",
            "ERROR tocca::backend::connect: Could not open the database generation=0 store_error=io",
        ] {
            assert_eq!(
                logs.lines_with(expected).len(),
                1,
                "{expected}\n{}",
                logs.text()
            );
        }
        assert!(!logs.text().contains("SECRET"), "{}", logs.text());
    }

    #[rstest]
    #[tokio::test]
    async fn a_failed_restart_logs_why_without_the_config(temp: TempDir) {
        let (_guard, logs) = crate::logging::capture();
        let old = connect(
            config(&temp.path().join("tocca.sqlite3")),
            Tokens::default(),
        )
        .await;
        let broken = ConfigError::Field {
            path: temp.path().join("SECRET-PATH-MARKER.toml"),
            field: "jira.site_url".to_owned(),
            reason: "must be an https URL",
        };

        assert_err!(rebuild(&old, 1, Err(broken), Tokens::default()).await);
        let restarted = rebuild(
            &old,
            2,
            Ok(config(&temp.path().join("tocca.sqlite3"))),
            Tokens::default(),
        )
        .await;

        assert_matches!(assert_ok!(restarted), Backend::Live(_));
        for expected in [
            "Restarting with the saved settings generation=1",
            "Could not load the config; the running backend stays generation=1 problem=invalid_field",
            "Restarting with the saved settings generation=2",
            "Backend ready generation=2 sources=[] setup_problems=0",
        ] {
            assert_eq!(
                logs.lines_with(expected).len(),
                1,
                "{expected}\n{}",
                logs.text()
            );
        }
        assert!(!logs.text().contains("SECRET"), "{}", logs.text());
        assert!(!logs.text().contains("site_url"), "{}", logs.text());
    }

    #[rstest]
    #[tokio::test]
    async fn a_first_run_becomes_live_once_the_config_loads(temp: TempDir) {
        let path = Path::new("/nonexistent/tocca/config.toml");
        let first = assert_ok!(
            rebuild(
                &Backend::Fixtures,
                0,
                Config::load(Some(path)),
                Tokens::default()
            )
            .await
        );
        assert_matches!(
            &first,
            Backend::Unavailable {
                needs_config: true,
                generation: 0,
                ..
            }
        );
        assert!(first.inbox().needs_config);

        let next = rebuild(
            &first,
            1,
            Ok(config(&temp.path().join("tocca.sqlite3"))),
            Tokens::read(&secrets(&[(TokenKind::GitHub, "github-fixture")])),
        )
        .await;

        let live = live(assert_ok!(next));
        assert_eq!(live.generation, 1);
        assert_eq!(live.service.configured_sources(), [Source::GitHub]);
        assert!(assert_ok!(live.polling.lock()).is_some());
    }

    #[rstest]
    #[tokio::test]
    async fn a_restart_keeps_the_store_and_applies_new_settings(temp: TempDir) {
        let database = temp.path().join("tocca.sqlite3");
        let old = connect(config(&database), Tokens::default())
            .await
            .start_polling(PollConfig::new(Duration::from_secs(3600)));
        let note = assert_ok!(old.add_note(None, "Kept across the restart").await);
        let mut changed = config(&temp.path().join("moved.sqlite3"));
        changed.mention_names = vec!["Renamed".to_owned()];
        "Peer review".clone_into(&mut changed.workflow.review_status);

        let new = live(assert_ok!(
            rebuild(&old, 1, Ok(changed), Tokens::default()).await
        ));

        let Backend::Live(old) = &old else {
            panic!("expected a live backend");
        };
        assert!(
            assert_ok!(old.polling.lock()).is_none(),
            "the old backend still polls"
        );

        assert_eq!(new.database_path, database);
        assert_eq!(new.mention_names, ["Renamed"]);
        assert_eq!(
            new.setup,
            [format!(
                "Restart tocca to use the database at {}",
                temp.path().join("moved.sqlite3").display()
            )]
        );
        let inbox = new.inbox(&new.service.snapshot());
        assert_eq!(inbox.generation, 1);
        assert!(
            inbox
                .threads
                .iter()
                .any(|thread| thread.id == crate::domain::ThreadId::for_note(&note.note.id))
        );
    }

    #[rstest]
    #[tokio::test]
    async fn a_broken_config_keeps_a_live_backend(temp: TempDir) {
        let old = connect(
            config(&temp.path().join("tocca.sqlite3")),
            Tokens::default(),
        )
        .await;
        let broken = Config::load(Some(Path::new("/nonexistent/tocca/config.toml")));

        let error = assert_err!(rebuild(&old, 1, broken, Tokens::default()).await);

        assert!(error.starts_with("No config file at "), "{error}");
    }

    #[test]
    fn a_missing_config_file_says_where_to_put_one() {
        let path = Path::new("/nonexistent/tocca/config.toml");
        let error = assert_err!(Config::load(Some(path)));
        assert_eq!(
            config_problem(&error),
            "No config file at /nonexistent/tocca/config.toml. Fill in Settings to create it"
        );
    }

    fn bench_contexts_500() -> (Vec<Context>, Vec<Context>, Vec<Context>, Timestamp) {
        let at: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
        let jira = (1_u32..=150)
            .map(|idx| {
                Context::Ticket(Ticket {
                    key: TicketKey::parse(&format!("OPS-{idx}")).expect("valid key"),
                    summary: format!("Harden background sync retry queue batch #{idx}"),
                    status: "In Progress".to_owned(),
                    category: StatusCategory::InProgress,
                    url: format!("https://jira.example.test/browse/OPS-{idx}"),
                    updated_at: at,
                    discussion: Discussion::default(),
                    relations: Relations::default(),
                    not_mine: false,
                    unavailable: None,
                })
            })
            .collect();
        let github = (1_u64..=150)
            .map(|idx| {
                Context::PullRequest(PullRequest {
                    repo: "acme/backend-service".to_owned(),
                    number: idx,
                    title: format!("OPS-{idx}: Tighten idempotency checks for webhook ingest"),
                    url: format!("https://github.example.test/acme/backend-service/pull/{idx}"),
                    description: String::new(),
                    author: Person {
                        id: format!("dev-{idx}"),
                        name: format!("Developer {idx}"),
                    },
                    role: if idx.is_multiple_of(2) {
                        PrRole::Author
                    } else {
                        PrRole::Reviewer { requested: true }
                    },
                    state: PrState::Open,
                    checks: Checks::Passing,
                    review: ReviewDecision::Pending,
                    unanswered: vec![Message {
                        author: Person {
                            id: "rev-1".to_owned(),
                            name: "Reviewer 1".to_owned(),
                        },
                        from_me: false,
                        text: "Should we cap retries when upstream returns 429?".to_owned(),
                        at,
                        url: Some(format!(
                            "https://github.example.test/acme/backend-service/pull/{idx}#r1"
                        )),
                        mentions_me: false,
                    }],
                    reviewed_at: None,
                    ticket: TicketKey::parse(&format!("OPS-{idx}")),
                    updated_at: at,
                    merged_at: None,
                    head_branch: String::new(),
                    base_branch: String::new(),
                    staging: Staging::Untracked,
                })
            })
            .collect();
        let slack = (1_u32..=200)
            .map(|idx| {
                Context::Slack(SlackThread {
                    skipped: 0,
                    channel_id: format!("C01OPS{idx:03}"),
                    channel_name: "backend-ops".to_owned(),
                    kind: ChannelKind::Channel,
                    thread_ts: format!("171257{idx:04}.000100"),
                    permalink: format!(
                        "https://slack.example.test/archives/C01OPS{idx:03}/p171257{idx:04}000100"
                    ),
                    messages: (1_u32..=3)
                        .map(|msg| Message {
                            author: Person {
                                id: format!("U{msg:04}"),
                                name: format!("Teammate {msg}"),
                            },
                            from_me: msg == 2,
                            text: format!("Rollout status for OPS-{idx} message {msg}"),
                            at,
                            url: None,
                            mentions_me: false,
                        })
                        .collect(),
                    ticket: TicketKey::parse(&format!("OPS-{idx}")),
                })
            })
            .collect();
        (jira, github, slack, at)
    }

    fn print_stats(label: &str, mut samples: Vec<Duration>) {
        samples.sort_unstable();
        let count = u32::try_from(samples.len()).expect("sample count fits u32");
        let total_ms: f64 = samples.iter().map(|d| d.as_secs_f64() * 1000.0).sum();
        let min_ms = samples[0].as_secs_f64() * 1000.0;
        let p50_ms = samples[samples.len() / 2].as_secs_f64() * 1000.0;
        let p95_ms = samples[samples.len().saturating_mul(95) / 100].as_secs_f64() * 1000.0;
        let mean_ms = total_ms / f64::from(count);
        println!("{label}: min={min_ms:.3} p50={p50_ms:.3} p95={p95_ms:.3} mean={mean_ms:.3}");
    }

    #[tokio::test]
    #[ignore = "manual performance benchmark"]
    async fn benchmark_startup_500_contexts() {
        const ITERATIONS: usize = 25;

        let temp = assert_ok!(tempdir());
        let db_path = temp.path().join("tocca.sqlite3");
        let (jira, github, slack, at) = bench_contexts_500();

        {
            let store = assert_ok!(Store::open(&db_path).await);
            assert_ok!(store.save_sync_snapshot(Source::Jira, &jira, at).await);
            assert_ok!(store.save_sync_snapshot(Source::GitHub, &github, at).await);
            assert_ok!(store.save_sync_snapshot(Source::Slack, &slack, at).await);
            for i in 1_u64..=30 {
                assert_ok!(store.mark_pr_shared("acme/backend-service", i, at).await);
            }
            for i in 1_u32..=15 {
                assert_ok!(store.create_note(None, &format!("Note {i}"), at).await);
            }
            store.close().await;
        }

        let example =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config/minimal.toml");
        let cfg = config(&db_path);
        let secret_store = secrets(&[
            (TokenKind::Jira, "jira-fixture"),
            (TokenKind::GitHub, "github-fixture"),
            (TokenKind::Slack, "xoxp-fixture"),
        ]);

        // Warmup
        for _ in 0..3 {
            let backend = connect(cfg.clone(), Tokens::read(&secret_store)).await;
            assert_matches!(backend, Backend::Live(_));
        }

        let mut config_load = Vec::with_capacity(ITERATIONS);
        let mut store_open = Vec::with_capacity(ITERATIONS);
        let mut clients_build = Vec::with_capacity(ITERATIONS);
        let mut sync_build = Vec::with_capacity(ITERATIONS);
        let mut full_connect = Vec::with_capacity(ITERATIONS);

        for _ in 0..ITERATIONS {
            let t = Instant::now();
            let _ = assert_ok!(Config::load(Some(&example)));
            config_load.push(t.elapsed());

            let t = Instant::now();
            let store = assert_ok!(Store::open(&db_path).await);
            store_open.push(t.elapsed());

            let tokens = Tokens::read(&secret_store);
            let t = Instant::now();
            let http = assert_ok!(shared_http_client());
            let _j = jira_source(
                http.clone(),
                &cfg.jira,
                tokens.jira.as_ref().expect("jira token"),
            );
            let _g = assert_ok!(github_source(
                http.clone(),
                &cfg,
                tokens.github.as_ref().expect("gh token"),
            ));
            let _s = slack_source(http, &cfg, tokens.slack.as_ref().expect("slack token"));
            clients_build.push(t.elapsed());

            let t = Instant::now();
            let service = assert_ok!(
                SyncService::builder(store.clone())
                    .jira_projects(cfg.jira.project_prefixes.iter().cloned())
                    .workflow(cfg.workflow.clone())
                    .build()
                    .await
            );
            sync_build.push(t.elapsed());
            assert_eq!(service.snapshot().threads.len(), 215);
            drop(service);
            store.close().await;

            let t = Instant::now();
            let backend = connect(cfg.clone(), Tokens::read(&secret_store)).await;
            full_connect.push(t.elapsed());
            assert_matches!(backend, Backend::Live(_));
        }

        println!("BENCHMARK_STARTUP_500_CONTEXTS contexts=500 notes=15 shared_prs=30");
        print_stats("config_load_ms", config_load);
        print_stats("store_open_ms", store_open);
        print_stats("clients_build_shared_ms", clients_build);
        print_stats("sync_build_load_and_snapshot_ms", sync_build);
        print_stats("full_connect_ms", full_connect);
    }

    #[rstest]
    #[tokio::test]
    async fn shared_http_client_keeps_per_source_auth_isolated(temp: TempDir) {
        let server = MockServer::start().await;
        // Jira uses Basic auth, GitHub uses Bearer github-secret, Slack uses Bearer xoxp-secret.
        Mock::given(method("POST"))
            .and(path("/rest/api/3/search/jql"))
            .and(header(
                "authorization",
                "Basic ZGV2QGV4YW1wbGUuY29tOmppcmEtc2VjcmV0",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "isLast": true,
                "issues": [],
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(header("authorization", "Bearer github-secret"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": {
                    "search": {
                        "issueCount": 0,
                        "nodes": [],
                        "pageInfo": { "hasNextPage": false, "endCursor": null }
                    }
                }
            })))
            .expect(4)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/slack/users.conversations"))
            .and(header("authorization", "Bearer xoxp-secret"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true,
                "channels": [],
                "response_metadata": { "next_cursor": "" }
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/slack/conversations.history"))
            .and(header("authorization", "Bearer xoxp-secret"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true,
                "messages": [],
                "response_metadata": { "next_cursor": "" }
            })))
            .expect(1)
            .mount(&server)
            .await;

        let mut cfg = config(&temp.path().join("tocca.sqlite3"));
        cfg.jira.site_url = assert_ok!(Url::parse(&server.uri()));
        cfg.jira.account_email = "dev@example.com".to_owned();
        cfg.github.api_base = assert_ok!(Url::parse(&server.uri()));
        cfg.slack.api_base = assert_ok!(Url::parse(&format!("{}/slack", server.uri())));

        let tokens = Tokens::read(&secrets(&[
            (TokenKind::Jira, "jira-secret"),
            (TokenKind::GitHub, "github-secret"),
            (TokenKind::Slack, "xoxp-secret"),
        ]));
        let live = live(connect(cfg, tokens).await);
        let report = assert_ok!(live.service.refresh().await);
        assert!(report.all_succeeded(), "{:?}", report.outcomes);
    }
}
