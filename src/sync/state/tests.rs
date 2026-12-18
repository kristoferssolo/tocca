use super::*;
use crate::{
    bench,
    domain::{Checks, PrState, TicketKey},
    engine::wait_signals,
};
use claims::assert_ok;
use std::{hint::black_box, time::Instant};

#[test]
#[ignore = "manual performance benchmark"]
fn benchmark_rebuild_500_contexts() {
    const WARMUP: u32 = 10;
    const ITERATIONS: u32 = 200;

    let base_ts: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
    let mut contexts = Vec::with_capacity(500);
    contexts.extend((1_u32..=150).map(|i| Context::Ticket(bench::ticket(i, base_ts))));
    contexts.extend(
        (1_u64..=150)
            .map(|i| Context::PullRequest(bench::pull_request(bench::REPO, i, 2, base_ts))),
    );
    contexts.extend((1_u32..=200).map(|i| {
        bench::slack(i, base_ts, |msg| {
            format!("Checking on rollout status for OPS-{i} message {msg}, logs look steady.")
        })
    }));
    assert_eq!(contexts.len(), 500);

    let mut inputs = CachedInputs {
        contexts,
        marks: HashMap::new(),
        waits: HashMap::new(),
        lapsed_waits: Vec::new(),
        context_marks: HashMap::new(),
        shared_for_review: HashSet::new(),
        auto_transitions: HashMap::new(),
        placements: HashMap::new(),
        reads: ReadState::default(),
        sync_states: HashMap::new(),
        dirty_threads: false,
    };
    let config = RebuildConfig {
        jira_projects: vec!["OPS".to_owned()],
        workflow: WorkflowConfig::default(),
        auto_settle_on_merge: true,
    };

    for _ in 0..WARMUP {
        let threads = inputs.build_threads(&config, base_ts);
        assert_eq!(threads.len(), 200);
    }

    let (watch_tx, _watch_rx) = watch::channel(inputs.initial_snapshot(&config, base_ts));
    let cap = usize::try_from(ITERATIONS).expect("fits usize");
    let mut rebuild_only = Vec::with_capacity(cap);
    let mut rebuild_and_publish = Vec::with_capacity(cap);

    for idx in 1..=ITERATIONS {
        let now = assert_ok!(Timestamp::from_second(
            base_ts.as_second().saturating_add(i64::from(idx))
        ));
        let start = Instant::now();
        let threads = inputs.build_threads(&config, now);
        rebuild_only.push(start.elapsed());
        assert_eq!(threads.len(), 200);

        inputs.sync_states.insert(
            Source::Jira,
            SyncState {
                last_synced_at: Some(now),
                last_error: None,
            },
        );
        let start = Instant::now();
        let snapshot = inputs.rebuild_and_publish(&config, now, &watch_tx);
        rebuild_and_publish.push(start.elapsed());
        assert_eq!(snapshot.revision, u64::from(idx));
        assert_eq!(snapshot.threads.len(), 200);
    }

    let read_start = Instant::now();
    for _ in 0_u32..10_000 {
        let snap = Arc::clone(&watch_tx.borrow());
        black_box(snap.revision);
    }
    let read_ns = read_start.elapsed().as_secs_f64() * 1e9 / 10_000.0;

    println!("BENCHMARK_SYNC_REBUILD_500_CONTEXTS contexts=500 threads=200");
    bench::print_stats("rebuild_only_ms", rebuild_only);
    bench::print_stats("rebuild_and_publish_ms", rebuild_and_publish);
    println!("snapshot_arc_read_ns: mean={read_ns:.1}");
}

#[test]
fn a_lapsed_wait_stays_lapsed_when_the_item_changes_back_before_pruning() {
    let now: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
    let draft = |checks| {
        let mut context = Context::PullRequest(bench::pull_request("acme/api", 2, 2, now));
        if let Context::PullRequest(pr) = &mut context {
            pr.state = PrState::Draft;
            pr.unanswered.clear();
            pr.checks = checks;
        }
        context
    };
    let mut inputs = CachedInputs {
        contexts: vec![draft(Checks::Passing)],
        marks: HashMap::new(),
        waits: HashMap::new(),
        lapsed_waits: Vec::new(),
        context_marks: HashMap::new(),
        shared_for_review: HashSet::new(),
        auto_transitions: HashMap::new(),
        placements: HashMap::new(),
        reads: ReadState::default(),
        sync_states: HashMap::new(),
        dirty_threads: false,
    };
    let config = RebuildConfig {
        jira_projects: vec!["OPS".to_owned()],
        workflow: WorkflowConfig::default(),
        auto_settle_on_merge: true,
    };
    let (watch_tx, _rx) = watch::channel(inputs.initial_snapshot(&config, now));
    let thread = Arc::clone(&watch_tx.borrow().threads[0]);
    let wait = Wait {
        at: now,
        remind_at: None,
        baseline: wait_signals(&thread.contexts, &thread.actions),
    };
    inputs.set_wait(thread.id.clone(), wait);
    let waiting = inputs.rebuild_and_publish(&config, now, &watch_tx);
    assert_eq!(waiting.threads[0].state, ThreadState::Waiting);

    let mut fetched = |checks| {
        inputs.apply_refresh_updates(vec![AppliedSourceUpdate::Succeeded {
            source: Source::GitHub,
            contexts: Some(vec![draft(checks)]),
            shared_prs: Vec::new(),
            synced_at: now,
        }]);
        let snapshot = inputs.rebuild_and_publish(&config, now, &watch_tx);
        snapshot.threads[0].waiting
    };
    assert_eq!(fetched(Checks::Failing), None);
    assert_eq!(
        fetched(Checks::Passing),
        None,
        "the wait does not come back"
    );
    assert_eq!(inputs.take_lapsed_waits(), vec![(thread.id.clone(), now)]);
}

#[test]
fn rebuild_reuses_arc_pointers_for_unchanged_threads() {
    let now: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
    let mut inputs = CachedInputs {
        contexts: vec![
            Context::Ticket(bench::ticket(1, now)),
            Context::Ticket(bench::ticket(2, now)),
        ],
        marks: HashMap::new(),
        waits: HashMap::new(),
        lapsed_waits: Vec::new(),
        context_marks: HashMap::new(),
        shared_for_review: HashSet::new(),
        auto_transitions: HashMap::new(),
        placements: HashMap::new(),
        reads: ReadState::default(),
        sync_states: HashMap::new(),
        dirty_threads: false,
    };
    let config = RebuildConfig {
        jira_projects: vec!["OPS".to_owned()],
        workflow: WorkflowConfig::default(),
        auto_settle_on_merge: true,
    };
    let initial = inputs.initial_snapshot(&config, now);
    let (watch_tx, _rx) = watch::channel(Arc::clone(&initial));

    // Updating only sync_states reuses the entire Arc<[Arc<Thread>]> slice.
    inputs.sync_states.insert(
        Source::Jira,
        SyncState {
            last_synced_at: Some(now),
            last_error: None,
        },
    );
    let after_sync_state = inputs.rebuild_and_publish(&config, now, &watch_tx);
    assert_eq!(after_sync_state.revision, 1);
    assert!(Arc::ptr_eq(&initial.threads, &after_sync_state.threads));

    // Snoozing thread 1 replaces thread 1's Arc while keeping thread 2's Arc identical.
    let id_1 = ThreadId::for_ticket(&TicketKey::parse("OPS-1").expect("valid key"));
    let id_2 = ThreadId::for_ticket(&TicketKey::parse("OPS-2").expect("valid key"));
    let until: Timestamp = assert_ok!("2026-12-12T09:00:00Z".parse());
    inputs.set_mark(id_1.clone(), Mark::Snoozed { until });
    let after_mark = inputs.rebuild_and_publish(&config, now, &watch_tx);
    assert_eq!(after_mark.revision, 2);

    let before_1 = initial.threads.iter().find(|t| t.id == id_1).expect("t1");
    let before_2 = initial.threads.iter().find(|t| t.id == id_2).expect("t2");
    let after_1 = after_mark
        .threads
        .iter()
        .find(|t| t.id == id_1)
        .expect("t1");
    let after_2 = after_mark
        .threads
        .iter()
        .find(|t| t.id == id_2)
        .expect("t2");
    assert!(!Arc::ptr_eq(before_1, after_1));
    assert!(Arc::ptr_eq(before_2, after_2));
}
