use super::*;
use crate::{
    api::StandupId,
    bench,
    config::Config,
    domain::{Action, NewRelation, ThreadId, ThreadState, TicketKey},
    store::{Source, Store},
};
use claims::{assert_err, assert_ok, assert_some};
use rstest::{fixture, rstest};
use std::{
    assert_matches,
    hint::black_box,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use tempfile::{TempDir, tempdir};
use tokio::time;

struct Fixture {
    backend: Backend,
    _temp: TempDir,
}

/// A live backend with an empty store and no source tokens
#[fixture]
async fn live() -> Fixture {
    let temp = assert_ok!(tempdir());
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config/minimal.toml");
    let mut config = assert_ok!(Config::load(Some(&example)));
    config.database_path = temp.path().join("tocca.sqlite3");
    let backend = connect(config, Tokens::default()).await;
    assert_matches!(backend, Backend::Live(_));
    Fixture {
        backend,
        _temp: temp,
    }
}

fn refused_by_jira() -> ApiError {
    ApiError::Sync(SyncError::ActionFailed {
        source: Source::Jira,
        error: JiraError::Unauthorized(crate::sources::jira::JiraErrorBody {
            error_messages: vec!["SECRET-BODY-MARKER".to_owned()],
            ..Default::default()
        })
        .into(),
    })
}

fn unsaved() -> ApiError {
    ApiError::Sync(SyncError::Store(Arc::new(crate::store::StoreError::Io(
        std::io::Error::other("SECRET-PATH-MARKER"),
    ))))
}

#[rstest]
#[case::user_input(|| ApiError::InvalidTicketKey("SECRET-INPUT-MARKER".to_owned()), "DEBUG", "invalid_request")]
#[case::source_refusal(refused_by_jira, " WARN", "auth")]
#[case::store(unsaved, "ERROR", "store")]
fn failed_requests_log_the_operation_and_kind_only(
    #[case] error: fn() -> ApiError,
    #[case] level: &str,
    #[case] failure: &str,
) {
    let (_guard, logs) = crate::logging::capture();

    let client_error = failed("perform_action")(error());

    assert!(
        client_error.to_string().contains("SECRET"),
        "the UI still sees it"
    );
    let lines = logs.lines_with("Request failed");
    assert_eq!(lines.len(), 1, "{}", logs.text());
    let expected = format!(
        "{level} tocca::backend: Request failed operation=perform_action failure={failure}"
    );
    assert!(lines[0].contains(&expected), "{expected}\n{}", lines[0]);
    assert!(!logs.text().contains("SECRET"), "{}", logs.text());
}

#[rstest]
#[tokio::test]
async fn standalone_notes_become_threads_that_can_be_snoozed(#[future(awt)] live: Fixture) {
    let backend = &live.backend;
    let added = assert_ok!(backend.add_note(None, "  Ask Dace about QA data ").await);
    assert_eq!(added.note.text, "Ask Dace about QA data");
    let thread = assert_some!(added.inbox.threads.first()).id.clone();
    assert_eq!(thread, ThreadId::for_note(&added.note.id));

    let until = assert_ok!("2030-01-01T09:00:00Z".parse());
    let snoozed = assert_ok!(backend.snooze(&thread, until).await);
    assert_eq!(
        assert_some!(snoozed.threads.first()).state,
        ThreadState::Snoozed { until }
    );
    assert!(snoozed.revision > added.inbox.revision);

    let cleared = assert_ok!(backend.clear_mark(&thread).await);
    assert_eq!(
        assert_some!(cleared.threads.first()).state,
        ThreadState::Inbox
    );
    assert_matches!(
        assert_err!(backend.add_note(None, " \n\t").await),
        ApiError::BlankNote
    );
}

#[rstest]
#[tokio::test]
async fn a_blank_standup_keeps_the_saved_one(#[future(awt)] live: Fixture) {
    let backend = &live.backend;
    let saved = assert_ok!(
        backend
            .save_standup(StandupId(1), "  1. Shipped the export\n")
            .await
    );
    assert_eq!(saved.text, "1. Shipped the export");

    assert_matches!(
        assert_err!(backend.save_standup(saved.id, " \n").await),
        ApiError::BlankStandup
    );

    let kept = assert_some!(assert_ok!(backend.saved_standup().await));
    assert_eq!(kept.text, saved.text);
}

#[rstest]
#[tokio::test]
async fn editing_and_deleting_notes(#[future(awt)] live: Fixture) {
    let backend = &live.backend;
    let added = assert_ok!(backend.add_note(None, "First").await);

    let edited = assert_ok!(backend.edit_note(&added.note.id, "Second").await);
    assert_eq!(assert_some!(edited.threads.first()).title, "Second");

    let deleted = assert_ok!(backend.delete_note(&added.note.id).await);
    assert!(deleted.threads.is_empty());
    assert_matches!(
        assert_err!(backend.delete_note(&added.note.id).await),
        ApiError::NoteNotFound
    );
    assert_matches!(
        assert_err!(backend.edit_note(&added.note.id, "Third").await),
        ApiError::NoteNotFound
    );
}

#[rstest]
#[tokio::test]
async fn waiting_returns_at_once_when_the_caller_is_behind(#[future(awt)] live: Fixture) {
    let added = assert_ok!(live.backend.add_note(None, "Note").await);
    let shared = Shared::new(live.backend);
    let inbox = assert_some!(shared.wait_for_change(0, 0).await);
    assert_eq!(inbox.revision, added.inbox.revision);
    assert_eq!(inbox.threads.len(), 1);
}

#[rstest]
#[tokio::test]
async fn waiting_returns_none_after_idle_timeout(#[future(awt)] live: Fixture) {
    let rev = live.backend.inbox().revision;
    let shared = Shared::new(live.backend);
    time::pause();
    let outcome = shared.wait_for_change(0, rev).await;
    assert_eq!(outcome, None);
}

fn unavailable(generation: u64, setup: &str) -> Backend {
    Backend::Unavailable {
        setup: vec![setup.to_owned()],
        needs_config: true,
        generation,
    }
}

#[tokio::test]
async fn a_restart_wakes_waiters_with_the_new_backend() {
    let shared = Arc::new(Shared::new(unavailable(0, "No config file")));
    let waiter = tokio::spawn({
        let shared = Arc::clone(&shared);
        async move { shared.next_change(0, 0).await }
    });
    tokio::task::yield_now().await;

    let restarted = assert_ok!(
        shared
            .restart(|old, generation| async move {
                assert_eq!(old.generation(), 0);
                Ok(unavailable(generation, "No token"))
            })
            .await
    );

    assert_eq!(restarted.generation, 1);
    assert_eq!(restarted.setup, ["No token"]);
    assert_eq!(assert_ok!(waiter.await), restarted);
    assert_eq!(shared.current().generation(), 1);
}

#[tokio::test]
async fn a_restart_waits_for_running_operations() {
    let shared = Arc::new(Shared::new(unavailable(0, "No config file")));
    let running = shared.operate().await;
    let restart = tokio::spawn({
        let shared = Arc::clone(&shared);
        async move {
            shared
                .restart(|_, generation| async move { Ok(unavailable(generation, "No token")) })
                .await
        }
    });
    tokio::task::yield_now().await;

    let blocked = time::timeout(Duration::from_millis(50), shared.operate())
        .await
        .is_err();
    assert!(blocked, "an operation started during the restart");
    assert_eq!(running.generation(), 0);
    assert!(!restart.is_finished());

    drop(running);
    assert_ok!(assert_ok!(restart.await));
    assert_eq!(shared.operate().await.generation(), 1);
}

#[tokio::test]
async fn a_caller_with_an_older_backend_gets_the_current_one_at_once() {
    let shared = Shared::new(unavailable(3, "No token"));
    let inbox = shared.next_change(2, 40).await;
    assert_eq!(inbox.generation, 3);
    assert_eq!(inbox.setup, ["No token"]);
}

#[rstest]
#[tokio::test]
async fn a_failed_restart_keeps_the_backend_running(#[future(awt)] live: Fixture) {
    assert_ok!(live.backend.add_note(None, "Note").await);
    let shared = Shared::new(live.backend);

    let error = assert_err!(
        shared
            .restart(|_, _| async { Err("Invalid config".to_owned()) })
            .await
    );

    assert_eq!(error, "Invalid config");
    let current = shared.current();
    assert_matches!(&*current, Backend::Live(_));
    assert_eq!(current.inbox().threads.len(), 1);
}

#[rstest]
#[tokio::test]
async fn unconfigured_sources_report_their_state(#[future(awt)] live: Fixture) {
    let inbox = live.backend.inbox();
    let names = inbox
        .sources
        .iter()
        .map(|source| (source.name.as_str(), source.configured))
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [("Jira", false), ("GitHub", false), ("Slack", false)]
    );

    let action = Action::TransitionTicket {
        key: assert_some!(TicketKey::parse("ORB-1")),
        to_status: "In review".to_owned(),
    };
    let error = assert_err!(live.backend.perform_action(&action).await);
    assert_matches!(
        error,
        ApiError::Sync(SyncError::SourceNotConfigured(Source::Jira))
    );
}

#[tokio::test]
async fn an_unavailable_backend_explains_why() {
    let backend = Backend::Unavailable {
        setup: vec!["No config file".to_owned(), "No token".to_owned()],
        needs_config: true,
        generation: 0,
    };
    let inbox = backend.inbox();
    assert_eq!(inbox.setup, ["No config file", "No token"]);
    assert!(inbox.needs_config);
    let error = assert_err!(backend.settle(&ThreadId::from_stored("x".to_owned())).await);
    assert_eq!(
        error.to_string(),
        "tocca is not set up: No config file; No token"
    );
}

#[tokio::test]
async fn fixtures_are_read_only() {
    let backend = Backend::Fixtures;
    let inbox = backend.inbox();
    assert!(inbox.fixtures);
    assert_some!(inbox.threads.first());
    assert_matches!(
        assert_err!(backend.add_note(None, "Note").await),
        ApiError::Fixtures
    );
    assert_matches!(
        assert_err!(backend.draft_standup().await),
        ApiError::Fixtures
    );
    assert_eq!(backend.wait_for_next_change(0).await, None);
}

#[tokio::test]
async fn relations_reject_keys_that_do_not_parse() {
    let forged: TicketKey = assert_ok!(serde_json::from_value(serde_json::json!(
        "../rest/api/3/myself"
    )));
    let valid = assert_some!(TicketKey::parse("OPS-7"));

    let error = assert_err!(
        Backend::Fixtures
            .add_relation(&valid, &NewRelation::ChildOf, &forged)
            .await
    );

    assert_matches!(error, ApiError::InvalidTicketKey(key) if key == forged.as_str());
}

#[rstest]
#[case::path("../rest/api/3/myself", Some("../rest/api/3/myself"))]
#[case::blank("  ", Some(""))]
#[case::lowercase(" ops-7 ", None)]
#[tokio::test]
async fn added_tickets_validate_and_normalize_keys(
    #[case] typed: &str,
    #[case] invalid: Option<&str>,
) {
    let thread = ThreadId::from_stored("ticket:OPS-1".to_owned());

    let error = assert_err!(Backend::Fixtures.add_ticket(&thread, typed, true).await);

    match invalid {
        Some(shown) => assert_matches!(error, ApiError::InvalidTicketKey(key) if key == shown),
        None => assert_matches!(error, ApiError::Fixtures),
    }
}

#[tokio::test]
#[ignore = "manual performance benchmark"]
async fn benchmark_inbox_reads_500_contexts() {
    const ITERATIONS: usize = 500;

    let temp = assert_ok!(tempdir());
    let db_path = temp.path().join("tocca.sqlite3");
    let (jira, github, slack, at) = bench::contexts_500();

    {
        let store = assert_ok!(Store::open(&db_path).await);
        assert_ok!(store.save_sync_snapshot(Source::Jira, &jira, at).await);
        assert_ok!(store.save_sync_snapshot(Source::GitHub, &github, at).await);
        assert_ok!(store.save_sync_snapshot(Source::Slack, &slack, at).await);
        store.close().await;
    }

    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config/minimal.toml");
    let mut config = assert_ok!(Config::load(Some(&example)));
    config.database_path = db_path;
    let backend = connect(config, Tokens::default()).await;

    let mut inbox_reads = Vec::with_capacity(ITERATIONS);
    let mut json_roundtrip = Vec::with_capacity(100);
    let mut json_bytes = 0_usize;

    for _ in 0..20 {
        black_box(backend.inbox());
    }
    for _ in 0..ITERATIONS {
        let start = Instant::now();
        let inbox = backend.inbox();
        inbox_reads.push(start.elapsed());
        assert_eq!(inbox.threads.len(), 200);
        black_box(inbox);
    }
    let sample = backend.inbox();
    for _ in 0..100 {
        let start = Instant::now();
        let encoded = assert_ok!(serde_json::to_vec(&sample));
        json_bytes = encoded.len();
        let decoded: Inbox = assert_ok!(serde_json::from_slice(&encoded));
        json_roundtrip.push(start.elapsed());
        assert_eq!(decoded.threads.len(), 200);
    }

    println!("BENCHMARK_BACKEND_INBOX_500_CONTEXTS threads=200 json_bytes={json_bytes}");
    bench::print_stats("backend_inbox_ms", inbox_reads);
    bench::print_stats("inbox_json_roundtrip_ms", json_roundtrip);
}
