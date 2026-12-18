use super::*;
use crate::{
    domain::{
        ChannelKind, Checks, Message,
        PrRole::{self, Author},
        PrState::{self, Draft, Merged, Open},
        PullRequest, SlackThread, Staging, TicketKey,
    },
    fixtures::builders,
};
use claims::{assert_ok, assert_some};
use rstest::rstest;

pub(super) const MERGED_AT: i64 = 12;

pub(super) fn time(second: i64) -> Timestamp {
    assert_ok!(Timestamp::from_second(second))
}

pub(super) fn pr(number: u64, role: PrRole, state: PrState) -> PullRequest {
    PullRequest {
        repo: "example/blocks".to_owned(),
        url: format!("https://example.test/blocks/pull/{number}"),
        role,
        state,
        checks: Checks::Pending,
        ..builders::pull_request(
            ("blocks", number),
            "Stack the blocks",
            builders::person("pat", "Pat"),
            time(10),
        )
    }
}

pub(super) fn message(from_me: bool, second: i64) -> Message {
    Message {
        from_me,
        ..builders::message(
            &builders::person("pat", "Pat"),
            "How tall is the tower?",
            time(second),
        )
    }
}

pub(super) fn ticket(key: &TicketKey, status: &str, category: StatusCategory) -> Context {
    builders::ticket(key, "Build a tower", (status, category), time(8))
}

pub(super) fn single_thread(
    contexts: &[Context],
    shared: &HashSet<ThreadId>,
    mark: Option<Mark>,
) -> Thread {
    let marks = mark.map_or_else(HashMap::new, |mark| {
        HashMap::from([(ThreadId::for_pull_request("example/blocks", 1), mark)])
    });
    let threads = build_threads(
        &Input {
            contexts,
            marks: &marks,
            waits: &HashMap::new(),
            context_marks: &HashMap::new(),
            shared_for_review: shared,
            jira_projects: &["TWR"],
            workflow: &WorkflowConfig::default(),
            auto_transitions: &HashMap::new(),
            auto_settle_on_merge: true,
            placements: &HashMap::new(),
            reads: &ReadState::default(),
        },
        time(20),
    );
    assert_eq!(threads.len(), 1);
    assert_some!(threads.into_iter().next())
}

/// A Slack thread with messages `(from_me, second)`
pub(super) fn channel(said: &[(bool, i64)]) -> Context {
    let messages = said
        .iter()
        .map(|&(from_me, second)| message(from_me, second))
        .collect();
    slack(ChannelKind::Channel, "1.0", messages)
}

pub(super) fn tower_key() -> TicketKey {
    assert_some!(TicketKey::parse("TWR-17"))
}

pub(super) fn merged_pr(number: u64, staging: Staging) -> Context {
    let mut pr = pr(number, Author, Merged);
    pr.ticket = Some(tower_key());
    pr.merged_at = Some(time(MERGED_AT));
    pr.staging = staging;
    Context::PullRequest(pr)
}

fn slack_reply(from_me: bool, second: i64) -> Context {
    Context::Slack(SlackThread {
        skipped: 0,
        skipped_mention_at: None,
        channel_id: "C-TOWERS".to_owned(),
        channel_name: "tower-planning".to_owned(),
        kind: ChannelKind::Channel,
        thread_ts: "1784548800.000100".to_owned(),
        permalink: "https://example.test/slack/towers".to_owned(),
        messages: vec![message(from_me, second)],
        ticket: Some(tower_key()),
    })
}

/// Builds the TWR-17 thread with every authored PR already shared and any
/// other ticket moved into it
pub(super) fn ticket_thread(
    contexts: &[Context],
    mark: Option<Mark>,
    attempted: Option<i64>,
    on_merge: bool,
) -> Thread {
    let key = tower_key();
    let marks = mark.map_or_else(HashMap::new, |mark| {
        HashMap::from([(ThreadId::for_ticket(&key), mark)])
    });
    let auto_transitions = attempted.map_or_else(HashMap::new, |second| {
        HashMap::from([(key.clone(), time(second))])
    });
    let shared = contexts
        .iter()
        .filter_map(|context| match context {
            Context::PullRequest(pr) => Some(ThreadId::for_pull_request(&pr.repo, pr.number)),
            _ => None,
        })
        .collect();
    let placements = contexts
        .iter()
        .filter(|context| matches!(context, Context::Ticket(ticket) if ticket.key != key))
        .map(|context| {
            let target = Some(ThreadId::for_ticket(&key));
            let placement = Placement {
                target,
                added_at: None,
            };
            (context.key(), placement)
        })
        .collect();
    let threads = build_threads(
        &Input {
            contexts,
            marks: &marks,
            waits: &HashMap::new(),
            context_marks: &HashMap::new(),
            shared_for_review: &shared,
            jira_projects: &["TWR"],
            workflow: &WorkflowConfig::default(),
            auto_transitions: &auto_transitions,
            auto_settle_on_merge: on_merge,
            placements: &placements,
            reads: &ReadState::default(),
        },
        time(20),
    );
    assert_eq!(threads.len(), 1);
    assert_some!(threads.into_iter().next())
}

pub(super) fn said(from_me: bool, second: i64, mentions_me: bool) -> Message {
    Message {
        mentions_me,
        ..message(from_me, second)
    }
}

pub(super) fn slack(kind: ChannelKind, thread_ts: &str, messages: Vec<Message>) -> Context {
    Context::Slack(SlackThread {
        skipped: 0,
        skipped_mention_at: None,
        channel_id: "C-TOWERS".to_owned(),
        channel_name: "tower-planning".to_owned(),
        kind,
        thread_ts: thread_ts.to_owned(),
        permalink: "https://example.test/slack/towers".to_owned(),
        messages,
        ticket: Some(tower_key()),
    })
}

/// Builds the TWR-17 thread with the given hand-set context statuses
pub(super) fn marked_thread(
    contexts: &[Context],
    context_marks: &[(&Context, ContextMark)],
) -> Thread {
    let context_marks = context_marks
        .iter()
        .map(|(context, mark)| (context.key(), *mark))
        .collect();
    let threads = build_threads(
        &Input {
            contexts,
            marks: &HashMap::new(),
            waits: &HashMap::new(),
            context_marks: &context_marks,
            shared_for_review: &HashSet::new(),
            jira_projects: &["TWR"],
            workflow: &WorkflowConfig::default(),
            auto_transitions: &HashMap::new(),
            auto_settle_on_merge: true,
            placements: &HashMap::new(),
            reads: &ReadState::default(),
        },
        time(20),
    );
    assert_eq!(threads.len(), 1);
    assert_some!(threads.into_iter().next())
}

/// A top-level DM message from someone else, about `ticket` if any
pub(super) fn dm(thread_ts: &str, second: i64, ticket: Option<&str>) -> Context {
    Context::Slack(SlackThread {
        skipped: 0,
        skipped_mention_at: None,
        channel_id: "D-ADA".to_owned(),
        channel_name: "ada".to_owned(),
        kind: ChannelKind::DirectMessage,
        thread_ts: thread_ts.to_owned(),
        permalink: format!("https://example.test/slack/ada/{thread_ts}"),
        messages: vec![Message {
            text: ticket.map_or_else(|| "Lunch?".to_owned(), |key| format!("Is {key} ready?")),
            ..message(false, second)
        }],
        ticket: ticket.and_then(TicketKey::parse),
    })
}

pub(super) fn mark(status: ContextStatus, auto: Turn, second: i64) -> ContextMark {
    ContextMark {
        status,
        auto,
        at: time(second),
    }
}

#[rstest]
#[case::future_snooze(Open, false, Some(Mark::Snoozed { until: time(21) }), ThreadState::Snoozed { until: time(21) })]
#[case::expired_snooze(Open, false, Some(Mark::Snoozed { until: time(19) }), ThreadState::Inbox)]
#[case::snooze_at_now(Open, true, Some(Mark::Snoozed { until: time(20) }), ThreadState::Waiting)]
#[case::settle_reopened_by_action(Open, false, Some(Mark::Settled { at: time(9) }), ThreadState::Inbox)]
#[case::settle_reopened_by_turn(Draft, true, Some(Mark::Settled { at: time(9) }), ThreadState::Inbox)]
#[case::settle_new_activity_waits(Open, true, Some(Mark::Settled { at: time(9) }), ThreadState::Settled { at: time(9) })]
#[case::settle_no_new_activity(Draft, true, Some(Mark::Settled { at: time(10) }), ThreadState::Settled { at: time(10) })]
#[case::no_mark_action_is_my_move(Open, false, None, ThreadState::Inbox)]
#[case::no_mark_done(Merged, true, None, ThreadState::Settled { at: time(10) })]
fn derives_state_with_marks(
    #[case] pr_state: PrState,
    #[case] shared: bool,
    #[case] mark: Option<Mark>,
    #[case] expected: ThreadState,
) {
    let pr = pr(1, Author, pr_state);
    let shared_prs = if shared {
        HashSet::from([ThreadId::for_pull_request(&pr.repo, pr.number)])
    } else {
        HashSet::new()
    };
    let thread = single_thread(&[Context::PullRequest(pr)], &shared_prs, mark);
    assert_eq!(thread.state, expected);
}

#[rstest]
#[case::in_qa("QA", None, None, true, ThreadState::Settled { at: time(MERGED_AT) })]
#[case::past_qa("Ready for production", None, None, true, ThreadState::Settled { at: time(MERGED_AT) })]
#[case::on_merge_off("QA", None, None, false, ThreadState::Waiting)]
#[case::reply_after_merge("QA", Some(slack_reply(false, 15)), None, true, ThreadState::Todo)]
#[case::own_reply_after_merge("QA", Some(slack_reply(true, 15)), None, true, ThreadState::Settled { at: time(MERGED_AT) })]
#[case::open_pr(
    "In review",
    Some(Context::PullRequest(pr(9, Author, Open))),
    None,
    true,
    ThreadState::Waiting
)]
#[case::snooze_wins("QA", None, Some(Mark::Snoozed { until: time(21) }), true, ThreadState::Snoozed { until: time(21) })]
#[case::expired_snooze("QA", None, Some(Mark::Snoozed { until: time(19) }), true, ThreadState::Settled { at: time(MERGED_AT) })]
#[case::earlier_settle("QA", None, Some(Mark::Settled { at: time(9) }), true, ThreadState::Settled { at: time(MERGED_AT) })]
#[case::later_settle("QA", None, Some(Mark::Settled { at: time(15) }), true, ThreadState::Settled { at: time(15) })]
fn settles_threads_when_authored_prs_merge(
    #[case] status: &str,
    #[case] extra: Option<Context>,
    #[case] mark: Option<Mark>,
    #[case] on_merge: bool,
    #[case] expected: ThreadState,
) {
    let mut contexts = vec![
        ticket(&tower_key(), status, StatusCategory::InProgress),
        merged_pr(1, Staging::Untracked),
    ];
    contexts.extend(extra.map(|context| match context {
        Context::PullRequest(mut pr) => {
            pr.ticket = Some(tower_key());
            Context::PullRequest(pr)
        }
        other => other,
    }));

    let thread = ticket_thread(&contexts, mark, None, on_merge);
    assert_eq!(thread.state, expected);
}

#[rstest]
#[case::ping("2.0", vec![message(true, 8), said(false, 13, true)])]
#[case::new_conversation("13.0", vec![message(false, 13)])]
fn settling_a_ticket_keeps_other_channel_conversations_independent(
    #[case] thread_ts: &str,
    #[case] messages: Vec<Message>,
) {
    let quiet = channel(&[(true, 9), (false, 12)]);
    let other = slack(ChannelKind::Channel, thread_ts, messages);
    let settled = Mark::Settled { at: time(10) };
    let thread = ticket_thread(&[quiet, other], Some(settled), None, true);
    assert_eq!(thread.state, ThreadState::Todo);
    assert_eq!(thread.contexts[0].turn, Turn::Done);
    assert_eq!(thread.contexts[1].ask, Some(time(13)));
}

#[test]
fn a_settled_conversation_stays_open_when_its_mention_scrolls_out() {
    let mut conversation = channel(&[(true, 9), (false, 13)]);
    let Context::Slack(slack) = &mut conversation else {
        panic!("expected a channel");
    };
    slack.skipped = 1;
    slack.skipped_mention_at = Some(time(12));
    let settled = Mark::Settled { at: time(10) };
    let thread = ticket_thread(&[conversation], Some(settled), None, false);
    assert_eq!(thread.state, ThreadState::Inbox);
    assert_some!(thread.contexts[0].unread);
}

#[rstest]
#[case::still_done(StatusCategory::Done, ThreadState::Settled { at: time(10) })]
#[case::reopened(StatusCategory::ToDo, ThreadState::Todo)]
fn a_ticket_update_does_not_revive_a_settled_channel_ask(
    #[case] category: StatusCategory,
    #[case] expected: ThreadState,
) {
    let asked = slack(ChannelKind::Channel, "1.0", vec![said(false, 9, true)]);
    let updated = builders::ticket(
        &tower_key(),
        "Build a tower",
        ("Updated", category),
        time(12),
    );
    let settled = Mark::Settled { at: time(10) };
    let thread = ticket_thread(&[asked, updated], Some(settled), None, false);
    assert_eq!(thread.state, expected);
    assert_eq!(thread.contexts[0].ask, None);
}

#[rstest]
#[case::in_progress("Ready for production", StatusCategory::InProgress)]
#[case::done("Production", StatusCategory::Done)]
fn a_ticket_move_does_not_revive_asks_settled_before_it(
    #[case] status: &str,
    #[case] category: StatusCategory,
    #[values(9, 13)] asked_at: i64,
    #[values(false, true)] in_ticket: bool,
) {
    let mut moved = builders::ticket(
        &tower_key(),
        "Build a tower",
        (status, category),
        time(MERGED_AT + 6),
    );
    let mut contexts = vec![merged_pr(1, Staging::Deployed)];
    if in_ticket {
        let Context::Ticket(ticket) = &mut moved else {
            panic!("expected a ticket");
        };
        ticket.discussion.comments = vec![said(false, asked_at, true)];
    } else {
        contexts.push(dm("1.0", asked_at, Some("TWR-17")));
    }
    contexts.push(moved);

    let thread = ticket_thread(&contexts, None, None, true);
    let expected = if asked_at > MERGED_AT {
        ThreadState::Todo
    } else {
        ThreadState::Settled {
            at: time(MERGED_AT),
        }
    };
    assert_eq!(thread.state, expected);
    assert_eq!(thread.automatic, []);
}

#[rstest]
#[case::open_ticket(StatusCategory::InProgress, ThreadState::Waiting)]
#[case::closed_ticket(StatusCategory::Done, ThreadState::Settled { at: time(10) })]
fn marking_an_open_ticket_done_does_not_settle_its_thread(
    #[case] category: StatusCategory,
    #[case] expected: ThreadState,
) {
    let tower = ticket(&tower_key(), "Building", category);
    let answered = slack(ChannelKind::Channel, "1.0", vec![said(true, 10, false)]);
    let auto = if category == StatusCategory::Done {
        Turn::Done
    } else {
        Turn::Mine
    };
    let thread = marked_thread(
        &[tower.clone(), answered],
        &[(&tower, mark(ContextStatus::Done, auto, 11))],
    );
    assert_eq!(thread.state, expected);
}
