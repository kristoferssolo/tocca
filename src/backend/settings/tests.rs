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
