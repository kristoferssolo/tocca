use super::*;
use crate::{bench, store::Source};
use claims::{assert_err, assert_ok, assert_some};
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
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config/minimal.toml");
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

    assert_matches!(&backend, Backend::Unavailable { setup, .. }
        if assert_some!(setup.last()).starts_with("Could not open the database at "));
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

#[test]
fn a_missing_config_file_says_where_to_put_one() {
    let path = Path::new("/nonexistent/tocca/config.toml");
    let error = assert_err!(Config::load(Some(path)));
    assert_eq!(
        config_problem(&error),
        "No config file at /nonexistent/tocca/config.toml. Fill in Settings to create it"
    );
}

#[tokio::test]
#[ignore = "manual performance benchmark"]
async fn benchmark_startup_500_contexts() {
    const ITERATIONS: usize = 25;

    let temp = assert_ok!(tempdir());
    let db_path = temp.path().join("tocca.sqlite3");
    let (jira, github, slack, at) = bench::contexts_500();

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

    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config/minimal.toml");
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
    bench::print_stats("config_load_ms", config_load);
    bench::print_stats("store_open_ms", store_open);
    bench::print_stats("clients_build_shared_ms", clients_build);
    bench::print_stats("sync_build_load_and_snapshot_ms", sync_build);
    bench::print_stats("full_connect_ms", full_connect);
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
