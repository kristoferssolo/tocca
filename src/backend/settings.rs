//! Settings reads and writes config.toml through [`ConfigFile`] and tokens
//! through the platform credential store. Changes restart the backend.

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
use reqwest::Client;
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
    // Drop the backend operation guard before talking to the keyring, which
    // may block on an unlock prompt and would otherwise stall restarts.
    let running_db = backend::shared()
        .await
        .database_path()
        .map(Path::to_path_buf);
    let path = match Config::default_path() {
        Ok(path) => path,
        Err(error) => return unreadable(&error),
    };
    let tokens = with_credentials(|store| Ok(token_states(store)))
        .await
        .unwrap_or_else(|error| unreadable_tokens(&error));
    view_of(&path, tokens, running_db.as_deref())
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

fn probe_http_client() -> Result<Client, reqwest::Error> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = shared_http_client()?;
    Ok(CLIENT.get_or_init(|| client).clone())
}

/// One cheap read-only request to `service` as `token`
async fn probe(
    service: Service,
    config: &Config,
    token: &SecretToken,
) -> Result<String, SettingsError> {
    let http = probe_http_client()?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_err, assert_ok};
    use reqwest::Url;
    use rstest::{fixture, rstest};
    use serde_json::json;
    use std::{assert_matches, cell::RefCell, collections::HashMap, fs};
    use tempfile::TempDir;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path},
    };

    const CONFIG: &str = "\
# Hand-written note
[jira]
site_url = \"https://jira.example.test\" # Required
account_email = \"reader@example.test\"

[github]
organization = \"example-engineering\"
login = \"example-reader\"

[slack]
user_id = \"U9876543210\"
review_channel_id = \"C0123456789\"
";

    #[derive(Default)]
    struct MemoryStore(RefCell<HashMap<TokenKind, String>>);

    impl SecretStore for MemoryStore {
        fn read(&self, kind: TokenKind) -> Result<SecretToken, SecretError> {
            let value = self.0.borrow().get(&kind).cloned();
            SecretToken::new(kind, value.ok_or(SecretError::Missing { kind })?)
        }

        fn write(&self, token: &SecretToken) -> Result<(), SecretError> {
            self.0
                .borrow_mut()
                .insert(token.kind(), token.expose_secret().to_owned());
            Ok(())
        }
    }

    #[fixture]
    fn dir() -> TempDir {
        assert_ok!(TempDir::new())
    }

    fn write_config(dir: &TempDir) -> PathBuf {
        let path = dir.path().join("config.toml");
        assert_ok!(fs::write(&path, CONFIG));
        path
    }

    #[rstest]
    fn stored_tokens_stay_out_of_the_config_and_the_view(dir: TempDir) {
        let path = write_config(&dir);
        let store = MemoryStore::default();

        let state = assert_ok!(store_in(
            &store,
            Service::Jira,
            &Zeroizing::new(" jira-fixture-secret \n".to_owned())
        ));

        assert_eq!(state, TokenState::Set);
        assert_eq!(
            assert_ok!(store.read(TokenKind::Jira)).expose_secret(),
            "jira-fixture-secret"
        );
        assert_eq!(assert_ok!(fs::read_to_string(&path)), CONFIG);
        let view = view_of(&path, token_states(&store), None);
        assert!(!format!("{view:?}").contains("jira-fixture-secret"));
        assert_eq!(
            view.tokens,
            [
                (Service::Jira, TokenState::Set),
                (Service::GitHub, TokenState::Missing),
                (Service::Slack, TokenState::Missing),
            ]
        );
    }

    #[test]
    fn a_malformed_token_is_not_stored_or_echoed() {
        let store = MemoryStore::default();
        let error = assert_err!(store_in(
            &store,
            Service::Slack,
            &Zeroizing::new("xoxb-bot-fixture".to_owned())
        ));
        assert!(!error.to_string().contains("xoxb-bot-fixture"));
        assert_matches!(
            store.read(TokenKind::Slack),
            Err(SecretError::Missing { .. })
        );
    }

    #[test]
    fn a_store_that_cannot_open_marks_every_token_unreadable() {
        let error = SecretError::NoKeychain;
        let states = unreadable_tokens(&error);
        assert!(
            states
                .iter()
                .all(|(_, state)| matches!(state, TokenState::Unreadable(_)))
        );
    }

    #[rstest]
    fn a_missing_config_file_is_a_first_run_without_problems(dir: TempDir) {
        let path = dir.path().join("tocca/config.toml");
        let view = view_of(&path, Vec::new(), None);
        assert_eq!(view.revision, None);
        assert_eq!(view.form, SettingsForm::default());
        assert_eq!(view.problems, []);
        assert_eq!(
            view.database_path,
            assert_ok!(default_database_path()).display().to_string()
        );
    }

    #[rstest]
    fn an_incomplete_config_file_lists_its_problems(dir: TempDir) {
        let path = dir.path().join("config.toml");
        assert_ok!(fs::write(&path, "poll_interval_seconds = 0\n[jira]\n"));
        let view = view_of(&path, Vec::new(), None);
        let fields = view
            .problems
            .iter()
            .map(|problem| problem.field)
            .collect::<Vec<_>>();
        assert!(fields.contains(&Some(Field::PollInterval)), "{fields:?}");
        assert!(fields.contains(&Some(Field::JiraSiteUrl)), "{fields:?}");
        assert!(
            fields.contains(&Some(Field::JiraAccountEmail)),
            "{fields:?}"
        );
        assert!(view.revision.is_some());
    }

    #[rstest]
    fn a_database_moved_by_hand_needs_a_restart(dir: TempDir) {
        let path = write_config(&dir);
        let running = dir.path().join("old.sqlite3");
        let view = view_of(&path, Vec::new(), Some(&running));
        assert_eq!(view.database_path, running.display().to_string());
        assert_eq!(view.restart.len(), 1);
        assert!(
            view.restart[0].starts_with("Restart tocca"),
            "{:?}",
            view.restart
        );
    }

    fn config(server: &MockServer) -> Config {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config/minimal.toml");
        let mut config = assert_ok!(Config::load(Some(&path)));
        let base = assert_ok!(Url::parse(&server.uri()));
        config.jira.site_url = base.clone();
        config.github.api_base = base;
        config.slack.api_base = assert_ok!(Url::parse(&format!("{}/slack", server.uri())));
        config
    }

    fn token(kind: TokenKind, value: &str) -> SecretToken {
        assert_ok!(SecretToken::new(kind, value.to_owned()))
    }

    #[tokio::test]
    async fn testing_jira_reads_the_signed_in_account() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/rest/api/3/myself"))
            .and(header(
                "authorization",
                "Basic cmVhZGVyQGV4YW1wbGUudGVzdDpqaXJhLWZpeHR1cmU=",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "accountId": "557058:fixture",
                "displayName": "Example Reader",
            })))
            .expect(1)
            .mount(&server)
            .await;

        let signed_in = assert_ok!(
            probe(
                Service::Jira,
                &config(&server),
                &token(TokenKind::Jira, "jira-fixture")
            )
            .await
        );

        assert_eq!(signed_in, "Signed in as Example Reader");
    }

    #[tokio::test]
    async fn testing_github_checks_the_login() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/user"))
            .and(header("authorization", "Bearer github-fixture"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "login": "someone-else",
            })))
            .expect(2)
            .mount(&server)
            .await;
        let mut config = config(&server);
        let token = token(TokenKind::GitHub, "github-fixture");

        let error = assert_err!(probe(Service::GitHub, &config, &token).await);
        assert_eq!(
            error.to_string(),
            "Signed in as someone-else, but Login is example-reader"
        );

        "Someone-Else".clone_into(&mut config.github.login);
        let signed_in = assert_ok!(probe(Service::GitHub, &config, &token).await);
        assert_eq!(signed_in, "Signed in as someone-else");
    }

    #[rstest]
    #[case::same_user("U9876543210", Ok("Signed in as reader"))]
    #[case::other_user(
        "U1111111111",
        Err("Signed in as reader (U1111111111), but User ID is U9876543210")
    )]
    #[tokio::test]
    async fn testing_slack_calls_auth_test(
        #[case] user_id: &str,
        #[case] expected: Result<&str, &str>,
    ) {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/slack/auth.test"))
            .and(header("authorization", "Bearer xoxp-fixture"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true,
                "user": "reader",
                "user_id": user_id,
            })))
            .expect(1)
            .mount(&server)
            .await;

        let outcome = probe(
            Service::Slack,
            &config(&server),
            &token(TokenKind::Slack, "xoxp-fixture"),
        )
        .await
        .map_err(|error| error.to_string());

        assert_eq!(
            outcome.as_deref(),
            expected.map_err(str::to_owned).as_deref()
        );
    }

    #[tokio::test]
    async fn a_refused_token_fails_the_test_without_echoing_it() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/rest/api/3/myself"))
            .respond_with(ResponseTemplate::new(401).set_body_string("Unauthorized"))
            .mount(&server)
            .await;

        let error = assert_err!(
            probe(
                Service::Jira,
                &config(&server),
                &token(TokenKind::Jira, "jira-fixture")
            )
            .await
        );

        assert_matches!(error, SettingsError::Jira(JiraError::Unauthorized(_)));
        assert!(!error.to_string().contains("jira-fixture"));
    }
}
