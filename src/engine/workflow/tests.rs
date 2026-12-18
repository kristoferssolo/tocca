use crate::{
    domain::{
        Action, Context,
        PrRole::{Author, Reviewer},
        PrState::{self, Closed, Draft, Merged, Open},
        PullRequest, ReadState, Staging, StatusCategory, ThreadId, ThreadState, TicketKey, Turn,
    },
    engine::{
        Input, WorkflowConfig, build_threads,
        tests::{
            MERGED_AT, marked_thread, merged_pr, pr, single_thread, ticket, ticket_thread, time,
            tower_key,
        },
    },
    fixtures::builders,
};
use claims::assert_some;
use rstest::rstest;
use std::collections::{HashMap, HashSet};

/// Open authored PR `number` from `head` into `base`, about ticket `key`
fn stacked(number: u64, head: &str, base: &str, key: &str) -> Context {
    Context::PullRequest(PullRequest {
        head_branch: head.to_owned(),
        base_branch: base.to_owned(),
        ticket: TicketKey::parse(key),
        ..pr(number, Author, Open)
    })
}

fn share(number: u64) -> Action {
    Action::ShareForReview {
        repo: "example/blocks".to_owned(),
        number,
    }
}

#[rstest]
#[case::unshared(&[], vec![("ticket:TWR-17", vec![1, 2]), ("ticket:TWR-18", vec![1, 2])], Vec::new())]
#[case::bottom_shared(&[1], Vec::new(), vec![("ticket:TWR-18", share(2))])]
#[case::top_shared(&[2], Vec::new(), vec![("ticket:TWR-17", share(1))])]
fn a_stack_shares_as_one_from_each_thread_until_a_member_is_shared(
    #[case] shared: &[u64],
    #[case] expected_stacks: Vec<(&str, Vec<u64>)>,
    #[case] expected_singles: Vec<(&str, Action)>,
) {
    let contexts = [
        stacked(2, "top", "bottom", "TWR-18"),
        stacked(1, "bottom", "main", "TWR-17"),
    ];
    let shared = shared
        .iter()
        .map(|&number| ThreadId::for_pull_request("example/blocks", number))
        .collect();
    let threads = build_threads(
        &Input {
            contexts: &contexts,
            marks: &HashMap::new(),
            waits: &HashMap::new(),
            context_marks: &HashMap::new(),
            shared_for_review: &shared,
            jira_projects: &["TWR"],
            workflow: &WorkflowConfig::default(),
            auto_transitions: &HashMap::new(),
            auto_settle_on_merge: true,
            placements: &HashMap::new(),
            reads: &ReadState::default(),
        },
        time(20),
    );
    let mut stacks = Vec::new();
    let mut singles = Vec::new();
    for thread in &threads {
        for action in &thread.actions {
            match action {
                Action::ShareStack { repo, numbers } => {
                    assert_eq!(repo, "example/blocks");
                    stacks.push((thread.id.as_str(), numbers.clone()));
                }
                other => singles.push((thread.id.as_str(), other.clone())),
            }
        }
    }
    stacks.sort_unstable();
    singles.sort_unstable_by(|a, b| a.0.cmp(b.0));
    assert_eq!(stacks, expected_stacks);
    assert_eq!(singles, expected_singles);
}

#[test]
fn a_stack_within_one_thread_is_offered_once() {
    let contexts = [
        stacked(1, "bottom", "main", "TWR-17"),
        stacked(2, "middle", "bottom", "TWR-17"),
        stacked(3, "top", "middle", "TWR-17"),
    ];
    let thread = marked_thread(&contexts, &[]);
    assert_eq!(
        thread.actions,
        [Action::ShareStack {
            repo: "example/blocks".to_owned(),
            numbers: vec![1, 2, 3],
        }]
    );
}

#[rstest]
#[case::backlog(StatusCategory::ToDo, "Queued", &[], Turn::New, None)]
#[case::in_progress(StatusCategory::InProgress, "Building", &[], Turn::Mine, None)]
#[case::done(StatusCategory::Done, "Done", &[], Turn::Done, None)]
#[case::draft(StatusCategory::InProgress, "Building", &[Draft], Turn::Theirs, None)]
#[case::needs_review_status(StatusCategory::InProgress, "Building", &[Open], Turn::Mine, Some("In review"))]
#[case::already_in_review(StatusCategory::InProgress, "In review", &[Open], Turn::Theirs, None)]
#[case::follow_up_in_qa(StatusCategory::InProgress, "QA", &[Merged, Open], Turn::Theirs, None)]
#[case::backlog_open_pr(StatusCategory::ToDo, "Queued", &[Open], Turn::Theirs, None)]
#[case::one_closed_unmerged(StatusCategory::InProgress, "In review", &[Merged, Closed], Turn::Mine, None)]
#[case::all_merged(StatusCategory::InProgress, "In review", &[Merged, Merged], Turn::Mine, Some("QA"))]
#[case::already_in_qa(StatusCategory::InProgress, "QA", &[Merged], Turn::Theirs, None)]
#[case::past_qa(StatusCategory::InProgress, "Ready for production", &[Merged], Turn::Theirs, None)]
#[case::follow_up_past_qa(StatusCategory::InProgress, "Ready for production", &[Merged, Open], Turn::Theirs, None)]
#[case::sent_back_from_qa(StatusCategory::InProgress, "In progress", &[Merged], Turn::Mine, Some("QA"))]
#[case::backlog_merged(StatusCategory::ToDo, "Queued", &[Merged], Turn::Mine, Some("QA"))]
#[case::done_merged(StatusCategory::Done, "Done", &[Merged], Turn::Done, None)]
fn derives_ticket_turn_and_transition(
    #[case] category: StatusCategory,
    #[case] status: &str,
    #[case] authored_prs: &[PrState],
    #[case] expected_turn: Turn,
    #[case] expected_status: Option<&str>,
) {
    let key = assert_some!(TicketKey::parse("TWR-17"));
    let mut contexts = vec![ticket(&key, status, category)];
    let mut reviewer_pr = pr(1, Reviewer { requested: false }, Open);
    reviewer_pr.ticket = Some(key.clone());
    contexts.push(Context::PullRequest(reviewer_pr));
    let mut shared = HashSet::new();
    for (number, &state) in (2..).zip(authored_prs) {
        let mut authored_pr = pr(number, Author, state);
        authored_pr.ticket = Some(key.clone());
        shared.insert(ThreadId::for_pull_request(&authored_pr.repo, number));
        contexts.push(Context::PullRequest(authored_pr));
    }

    let thread = single_thread(&contexts, &shared, None);
    assert_eq!(thread.contexts[0].turn, expected_turn);
    assert_eq!(
        thread.actions,
        expected_status
            .map(|status| Action::TransitionTicket {
                key,
                to_status: status.to_owned(),
            })
            .into_iter()
            .collect::<Vec<_>>()
    );
}

#[rstest]
#[case::review(Open, "Building", "Peer review")]
#[case::after_merge(Merged, "Peer review", "Verify")]
fn honors_configured_status_names(
    #[case] state: PrState,
    #[case] status: &str,
    #[case] expected_status: &str,
) {
    let key = assert_some!(TicketKey::parse("TWR-17"));
    let ticket = ticket(&key, status, StatusCategory::InProgress);
    let mut authored = pr(1, Author, state);
    authored.ticket = Some(key.clone());
    let threads = build_threads(
        &Input {
            contexts: &[ticket, Context::PullRequest(authored)],
            marks: &HashMap::new(),
            waits: &HashMap::new(),
            context_marks: &HashMap::new(),
            shared_for_review: &HashSet::from([ThreadId::for_pull_request("example/blocks", 1)]),
            jira_projects: &["TWR"],
            workflow: &WorkflowConfig {
                review_status: "Peer review".to_owned(),
                after_merge_status: "Verify".to_owned(),
                start_status: "In Progress".to_owned(),
            },
            auto_transitions: &HashMap::new(),
            auto_settle_on_merge: true,
            placements: &HashMap::new(),
            reads: &ReadState::default(),
        },
        time(20),
    );
    assert_eq!(
        threads[0].actions,
        [Action::TransitionTicket {
            key,
            to_status: expected_status.to_owned()
        }]
    );
}

#[derive(Debug, Clone, Copy)]
enum Move {
    Nothing,
    Manual,
    Automatic,
}

#[rstest]
#[case::deployed_and_pending(&[Staging::Deployed, Staging::Pending], None, Move::Nothing, Turn::Theirs, ThreadState::Settled { at: time(MERGED_AT) })]
#[case::deployed_and_untracked(&[Staging::Untracked, Staging::Deployed], None, Move::Automatic, Turn::Theirs, ThreadState::Settled { at: time(MERGED_AT) })]
#[case::earlier_merge_attempted(&[Staging::Deployed], Some(MERGED_AT - 1), Move::Automatic, Turn::Theirs, ThreadState::Settled { at: time(MERGED_AT) })]
#[case::attempt_recorded(&[Staging::Deployed], Some(MERGED_AT), Move::Manual, Turn::Mine, ThreadState::Inbox)]
#[case::untracked(&[Staging::Untracked], None, Move::Manual, Turn::Mine, ThreadState::Inbox)]
fn moves_merged_tickets_once_staged(
    #[case] staging: &[Staging],
    #[case] attempted: Option<i64>,
    #[case] expected_move: Move,
    #[case] expected_turn: Turn,
    #[case] expected_state: ThreadState,
) {
    let mut contexts = vec![ticket(
        &tower_key(),
        "In review",
        StatusCategory::InProgress,
    )];
    contexts.extend(
        (1..)
            .zip(staging)
            .map(|(number, &staging)| merged_pr(number, staging)),
    );

    let thread = ticket_thread(&contexts, None, attempted, true);
    let to_qa = vec![Action::TransitionTicket {
        key: tower_key(),
        to_status: "QA".to_owned(),
    }];
    let (manual, automatic) = match expected_move {
        Move::Nothing => (Vec::new(), Vec::new()),
        Move::Manual => (to_qa, Vec::new()),
        Move::Automatic => (Vec::new(), to_qa),
    };
    assert_eq!(thread.actions, manual);
    assert_eq!(thread.automatic, automatic);
    assert_eq!(thread.contexts[0].turn, expected_turn);
    assert_eq!(thread.state, expected_state);
}

#[rstest]
#[case::in_qa("QA", Turn::Theirs, ThreadState::Settled { at: time(MERGED_AT) })]
#[case::past_qa("Ready for production", Turn::Theirs, ThreadState::Settled { at: time(MERGED_AT) })]
#[case::sent_back("In progress", Turn::Mine, ThreadState::Inbox)]
fn a_second_ticket_past_review_keeps_its_item_settled(
    #[case] status: &str,
    #[case] expected_turn: Turn,
    #[case] expected_state: ThreadState,
) {
    let second = builders::ticket(
        &assert_some!(TicketKey::parse("TWR-18")),
        "Paint the tower",
        (status, StatusCategory::InProgress),
        time(MERGED_AT + 6),
    );
    let contexts = [
        ticket(&tower_key(), "Done", StatusCategory::Done),
        merged_pr(1, Staging::Deployed),
        second.clone(),
    ];
    let thread = ticket_thread(&contexts, None, None, true);
    let entry = assert_some!(thread.contexts.iter().find(|entry| entry.context == second));
    assert_eq!(entry.turn, expected_turn);
    assert_eq!(thread.state, expected_state);
    assert_eq!(thread.actions, []);
    assert_eq!(thread.automatic, []);
}
