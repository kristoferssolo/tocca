//! Derives the inbox from fetched contexts, workflow settings, and saved marks.
//!
//! Tickets, PRs, and Slack threads that name the same Jira key share a thread
//! even when the ticket is absent. An explicit key takes precedence over a key
//! found in a PR title or in Slack messages. Without a Jira key, a Slack thread
//! joins the group of the first PR reference that resolves to a fetched PR,
//! scanning the available messages from oldest to newest and each message from
//! left to right. Bare repository names must resolve to a single PR. Unlinked
//! contexts have their own threads. Notes attach to existing threads, including
//! standalone notes.
//!
//! In-progress tickets are the user's move unless an authored PR is open
//! (including drafts). Backlog tickets without an open PR are new asks, and
//! completed tickets are done. Open authored PRs are the user's move when they
//! are drafts, need a reply, have requested changes or failing checks, or are
//! approved. Open review requests are new asks while requested. Closed and
//! merged PRs are done. A Slack thread where someone else spoke last is a new
//! ask until the user has posted in it, then the user's move; it is done when
//! the user spoke last or it is empty.
//! Attached notes are informational. Standalone notes are the user's move.
//!
//! An open, non-draft authored PR can prompt a share to the review channel and,
//! unless the ticket is in the after-merge status, a ticket transition to the
//! review status. A ticket that is not done and not in the after-merge status
//! moves there once all its authored PRs have merged.
//! While any of those PRs waits for staging, nothing is offered. Once at least
//! one has reached staging and no attempt was recorded for the latest merge,
//! the transition is automatic; otherwise it is a manual action. A recorded
//! attempt covers a failed automatic move and a ticket sent back from QA.
//! A manual status fix makes the ticket the user's move, and any action makes
//! the thread the user's move. Automatic transitions are neither. A ticket in
//! the after-merge status with all authored PRs merged, or waiting on staging
//! or an automatic move, is someone else's move.
//!
//! With auto-settle on merge, a thread whose authored PRs have all merged or
//! closed, with at least one merged, counts as settled at the latest merge
//! unless it offers an action, has an active snooze, or has a later settled
//! mark.
//!
//! An active snooze takes precedence. A settled mark survives until newer
//! activity makes the thread the user's move or a new ask. Otherwise,
//! actionable threads are in the inbox, threads whose only open asks are new
//! are to do, all-done threads are settled, and the rest are waiting.
//!
//! Titles prefer the ticket, PR, first Slack message, and note in that order.
//! A message title takes up to 80 Unicode characters, including an ellipsis
//! when shortened. An empty Slack thread can fall back to its channel name.
//! The first PR's repository or first Slack channel supplies the project.
//! An empty Slack thread uses its root timestamp when available. Threads sort
//! by their latest context update, newest first, then by ID.

mod grouping;
mod presentation;

use crate::{
    domain::{
        Action, Checks, Context, Mark, PrRole, PrState, PullRequest, ReviewDecision, Staging,
        StatusCategory, Thread, ThreadContext, ThreadId, ThreadState, Ticket, TicketKey, Turn,
    },
    engine::{
        grouping::group_contexts,
        presentation::{project, title, updated_at},
    },
};
use jiff::Timestamp;
use std::collections::{HashMap, HashSet};

/// Jira status names used by the transition actions
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowConfig {
    pub review_status: String,
    pub after_merge_status: String,
}

impl Default for WorkflowConfig {
    fn default() -> Self {
        Self {
            review_status: "In review".to_owned(),
            after_merge_status: "QA".to_owned(),
        }
    }
}

/// Snapshot used to derive threads without reading any sources or storage
#[derive(Debug)]
pub struct Input<'a> {
    pub contexts: &'a [Context],
    pub marks: &'a HashMap<ThreadId, Mark>,
    /// IDs from [`ThreadId::for_pull_request`], even for PRs grouped under tickets
    pub shared_for_review: &'a HashSet<ThreadId>,
    pub jira_projects: &'a [&'a str],
    pub workflow: &'a WorkflowConfig,
    /// The latest merge time each ticket's automatic transition was attempted for
    pub auto_transitions: &'a HashMap<TicketKey, Timestamp>,
    /// Settle a thread when its authored pull requests merge
    pub auto_settle_on_merge: bool,
}

/// Builds the current threads. Pass the snapshot time to evaluate snoozes
#[must_use]
pub fn build_threads(input: &Input<'_>, now: Timestamp) -> Vec<Thread> {
    let mut threads: Vec<_> = group_contexts(input.contexts, input.jira_projects)
        .into_iter()
        .map(|(id, contexts)| build_thread(id, &contexts, input, now))
        .collect();
    threads.sort_unstable_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    threads
}

fn build_thread(id: ThreadId, contexts: &[&Context], input: &Input<'_>, now: Timestamp) -> Thread {
    let ticket = contexts.iter().find_map(|context| match context {
        Context::Ticket(ticket) => Some(ticket),
        _ => None,
    });
    let authored_prs: Vec<_> = contexts
        .iter()
        .filter_map(|context| match context {
            Context::PullRequest(pr) if pr.role == PrRole::Author => Some(pr),
            _ => None,
        })
        .collect();
    let has_open_pr = authored_prs
        .iter()
        .any(|pr| matches!(pr.state, PrState::Draft | PrState::Open));
    let merged_at = latest_merged_at(&authored_prs);
    let step = ticket.map_or(TicketStep::None, |ticket| {
        ticket_step(ticket, &authored_prs, merged_at, input)
    });
    let thread_contexts: Vec<_> = contexts
        .iter()
        .map(|&context| ThreadContext {
            context: context.clone(),
            turn: context_turn(context, &id, has_open_pr, &step),
        })
        .collect();
    let all_prs_finished = authored_prs
        .iter()
        .all(|pr| matches!(pr.state, PrState::Merged | PrState::Closed));
    let (manual, automatic) = match step {
        TicketStep::Manual(action) => (Some(action), Vec::new()),
        TicketStep::Automatic(action) => (None, vec![action]),
        TicketStep::Waiting | TicketStep::None => (None, Vec::new()),
    };
    let actions: Vec<_> = manual
        .into_iter()
        .chain(
            authored_prs
                .into_iter()
                .filter_map(|pr| share_for_review(pr, input.shared_for_review)),
        )
        .collect();
    let updated_at = updated_at(contexts);
    // A manual action outranks settling on merge, so a "Move to QA" stays visible
    let settled_on_merge =
        merged_at.filter(|_| input.auto_settle_on_merge && all_prs_finished && actions.is_empty());
    let mark = with_merge_settle(input.marks.get(&id).copied(), settled_on_merge, now);
    let state = thread_state(&thread_contexts, &actions, mark, updated_at, now);

    Thread {
        id,
        title: title(contexts, ticket),
        project: project(contexts),
        contexts: thread_contexts,
        state,
        actions,
        automatic,
        updated_at,
    }
}

/// What a ticket's status needs, given its authored pull requests
enum TicketStep {
    None,
    /// The user applies this transition
    Manual(Action),
    /// The sync service applies this transition
    Automatic(Action),
    /// Someone else moves next: staging, QA, or an automatic transition
    Waiting,
}

/// The latest merge among a thread's authored pull requests, which its
/// automatic transitions cover
#[must_use]
pub fn latest_merge(thread: &Thread) -> Option<Timestamp> {
    let authored_prs: Vec<_> = thread
        .contexts
        .iter()
        .filter_map(|context| match &context.context {
            Context::PullRequest(pr) if pr.role == PrRole::Author => Some(pr),
            _ => None,
        })
        .collect();
    latest_merged_at(&authored_prs)
}

fn latest_merged_at(authored_prs: &[&PullRequest]) -> Option<Timestamp> {
    authored_prs
        .iter()
        .filter(|pr| pr.state == PrState::Merged)
        .filter_map(|pr| pr.merged_at)
        .max()
}

/// An explicit snooze that is still active, or a settled mark at or after the
/// latest merge, outranks settling on merge.
fn with_merge_settle(
    mark: Option<Mark>,
    merged_at: Option<Timestamp>,
    now: Timestamp,
) -> Option<Mark> {
    let Some(merged_at) = merged_at else {
        return mark;
    };
    match mark {
        Some(Mark::Snoozed { until }) if until > now => mark,
        Some(Mark::Settled { at }) if at >= merged_at => mark,
        _ => Some(Mark::Settled { at: merged_at }),
    }
}

fn context_turn(context: &Context, id: &ThreadId, has_open_pr: bool, step: &TicketStep) -> Turn {
    match context {
        Context::Ticket(ticket) => match (ticket.category, step) {
            (StatusCategory::Done, _) => Turn::Done,
            (_, TicketStep::Manual(_)) => Turn::Mine,
            (StatusCategory::InProgress, TicketStep::None) if !has_open_pr => Turn::Mine,
            (StatusCategory::ToDo, TicketStep::None) if !has_open_pr => Turn::New,
            _ => Turn::Theirs,
        },
        Context::PullRequest(pr) => pr_turn(pr),
        // Having the last word is not waiting on anyone; a reply makes it the user's move
        Context::Slack(slack) => match slack.messages.last() {
            Some(message) if message.from_me => Turn::Done,
            Some(_) if slack.messages.iter().any(|message| message.from_me) => Turn::Mine,
            Some(_) => Turn::New,
            None => Turn::Done,
        },
        Context::Note(note) if *id == ThreadId::for_note(&note.id) => Turn::Mine,
        Context::Note(_) => Turn::Done,
    }
}

fn pr_turn(pr: &PullRequest) -> Turn {
    if matches!(pr.state, PrState::Merged | PrState::Closed) {
        return Turn::Done;
    }
    match pr.role {
        PrRole::Author
            if pr.state == PrState::Draft
                || !pr.unanswered.is_empty()
                || pr.checks == Checks::Failing
                || matches!(
                    pr.review,
                    ReviewDecision::Approved | ReviewDecision::ChangesRequested
                ) =>
        {
            Turn::Mine
        }
        PrRole::Reviewer { requested: true } => Turn::New,
        _ => Turn::Theirs,
    }
}

fn ticket_step(
    ticket: &Ticket,
    authored_prs: &[&PullRequest],
    merged_at: Option<Timestamp>,
    input: &Input<'_>,
) -> TicketStep {
    let workflow = input.workflow;
    let transition = |to_status: &String| Action::TransitionTicket {
        key: ticket.key.clone(),
        to_status: to_status.clone(),
    };
    // A ticket already past review, in the after-merge status, never moves back
    if ticket.category == StatusCategory::InProgress
        && ticket.status != workflow.review_status
        && ticket.status != workflow.after_merge_status
        && authored_prs.iter().any(|pr| pr.state == PrState::Open)
    {
        return TicketStep::Manual(transition(&workflow.review_status));
    }
    if ticket.category == StatusCategory::Done
        || authored_prs.is_empty()
        || !authored_prs.iter().all(|pr| pr.state == PrState::Merged)
    {
        return TicketStep::None;
    }
    if ticket.status == workflow.after_merge_status
        || authored_prs.iter().any(|pr| pr.staging == Staging::Pending)
    {
        return TicketStep::Waiting;
    }

    let deployed = authored_prs
        .iter()
        .any(|pr| pr.staging == Staging::Deployed);
    let attempted = |latest| {
        input
            .auto_transitions
            .get(&ticket.key)
            .is_some_and(|&attempted| attempted >= latest)
    };
    let action = transition(&workflow.after_merge_status);
    match merged_at {
        Some(latest) if deployed && !attempted(latest) => TicketStep::Automatic(action),
        _ => TicketStep::Manual(action),
    }
}

fn share_for_review(pr: &PullRequest, shared: &HashSet<ThreadId>) -> Option<Action> {
    (pr.state == PrState::Open
        && !shared.contains(&ThreadId::for_pull_request(&pr.repo, pr.number)))
    .then(|| Action::ShareForReview {
        repo: pr.repo.clone(),
        number: pr.number,
    })
}

fn thread_state(
    contexts: &[ThreadContext],
    actions: &[Action],
    mark: Option<Mark>,
    updated_at: Timestamp,
    now: Timestamp,
) -> ThreadState {
    let has_turn = |turn| contexts.iter().any(|context| context.turn == turn);
    let is_my_move = !actions.is_empty() || has_turn(Turn::Mine);
    let is_new = has_turn(Turn::New);
    match mark {
        Some(Mark::Snoozed { until }) if until > now => return ThreadState::Snoozed { until },
        Some(Mark::Settled { at }) if updated_at <= at || !(is_my_move || is_new) => {
            return ThreadState::Settled { at };
        }
        _ => {}
    }

    if is_my_move {
        ThreadState::Inbox
    } else if is_new {
        ThreadState::Todo
    } else if contexts.iter().all(|context| context.turn == Turn::Done) {
        ThreadState::Settled { at: updated_at }
    } else {
        ThreadState::Waiting
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        ChannelKind,
        Checks::{Failing, Passing},
        Message, Person,
        PrRole::{Author, Reviewer},
        PrState::{Closed, Draft, Merged, Open},
        ReviewDecision::{Approved, ChangesRequested, Pending},
        SlackThread, Staging, TicketKey,
    };
    use claims::{assert_ok, assert_some};
    use rstest::rstest;

    fn time(second: i64) -> Timestamp {
        assert_ok!(Timestamp::from_second(second))
    }

    fn person() -> Person {
        Person {
            id: "pat".to_owned(),
            name: "Pat".to_owned(),
        }
    }

    fn pr(number: u64, role: PrRole, state: PrState) -> PullRequest {
        PullRequest {
            repo: "example/blocks".to_owned(),
            number,
            title: "Stack the blocks".to_owned(),
            url: format!("https://example.test/blocks/pull/{number}"),
            description: String::new(),
            author: person(),
            role,
            state,
            checks: Checks::Pending,
            review: ReviewDecision::Pending,
            unanswered: Vec::new(),
            ticket: None,
            updated_at: time(10),
            merged_at: None,
            staging: Staging::Untracked,
        }
    }

    fn message(from_me: bool, second: i64) -> Message {
        Message {
            author: person(),
            from_me,
            text: "How tall is the tower?".to_owned(),
            at: time(second),
            url: None,
        }
    }

    fn ticket(key: &TicketKey, status: &str, category: StatusCategory) -> Context {
        Context::Ticket(Ticket {
            key: key.clone(),
            summary: "Build a tower".to_owned(),
            status: status.to_owned(),
            category,
            url: format!("https://example.test/browse/{key}"),
            updated_at: time(8),
            discussion: crate::domain::Discussion::default(),
        })
    }

    fn single_thread(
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
                shared_for_review: shared,
                jira_projects: &["TWR"],
                workflow: &WorkflowConfig::default(),
                auto_transitions: &HashMap::new(),
                auto_settle_on_merge: true,
            },
            time(20),
        );
        assert_eq!(threads.len(), 1);
        assert_some!(threads.into_iter().next())
    }

    #[rstest]
    #[case::draft(Author, Draft, Passing, Pending, false, Turn::Mine)]
    #[case::unanswered(Author, Open, Passing, Pending, true, Turn::Mine)]
    #[case::changes_requested(Author, Open, Passing, ChangesRequested, false, Turn::Mine)]
    #[case::failing_checks(Author, Open, Failing, Pending, false, Turn::Mine)]
    #[case::approved(Author, Open, Passing, Approved, false, Turn::Mine)]
    #[case::awaiting_review(Author, Open, Checks::Pending, Pending, false, Turn::Theirs)]
    #[case::merged(Author, Merged, Failing, Approved, true, Turn::Done)]
    #[case::closed(Author, Closed, Failing, ChangesRequested, true, Turn::Done)]
    #[case::review_requested(Reviewer { requested: true }, Open, Passing, Pending, false, Turn::New)]
    #[case::review_submitted(Reviewer { requested: false }, Open, Failing, ChangesRequested, true, Turn::Theirs)]
    #[case::review_merged(Reviewer { requested: true }, Merged, Passing, Pending, false, Turn::Done)]
    #[case::review_closed(Reviewer { requested: true }, Closed, Passing, Pending, false, Turn::Done)]
    fn derives_pull_request_turn(
        #[case] role: PrRole,
        #[case] state: PrState,
        #[case] checks: Checks,
        #[case] review: ReviewDecision,
        #[case] unanswered: bool,
        #[case] expected: Turn,
    ) {
        let mut pr = pr(1, role, state);
        pr.checks = checks;
        pr.review = review;
        if unanswered {
            pr.unanswered.push(message(false, 9));
        }
        let thread = single_thread(&[Context::PullRequest(pr)], &HashSet::new(), None);
        assert_eq!(thread.contexts[0].turn, expected);
        let actions = if role == Author && state == Open {
            vec![Action::ShareForReview {
                repo: "example/blocks".to_owned(),
                number: 1,
            }]
        } else {
            Vec::new()
        };
        assert_eq!(thread.actions, actions);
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
    #[case::done_open_pr(StatusCategory::Done, "Done", &[Open], Turn::Done, None)]
    #[case::partially_merged(StatusCategory::InProgress, "In review", &[Merged, Open], Turn::Theirs, None)]
    #[case::one_closed_unmerged(StatusCategory::InProgress, "In review", &[Merged, Closed], Turn::Mine, None)]
    #[case::all_merged(StatusCategory::InProgress, "In review", &[Merged, Merged], Turn::Mine, Some("QA"))]
    #[case::already_in_qa(StatusCategory::InProgress, "QA", &[Merged], Turn::Theirs, None)]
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
                shared_for_review: &HashSet::from([ThreadId::for_pull_request(
                    "example/blocks",
                    1,
                )]),
                jira_projects: &["TWR"],
                workflow: &WorkflowConfig {
                    review_status: "Peer review".to_owned(),
                    after_merge_status: "Verify".to_owned(),
                },
                auto_transitions: &HashMap::new(),
                auto_settle_on_merge: true,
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

    const MERGED_AT: i64 = 12;

    fn tower_key() -> TicketKey {
        assert_some!(TicketKey::parse("TWR-17"))
    }

    fn merged_pr(number: u64, staging: Staging) -> Context {
        let mut pr = pr(number, Author, Merged);
        pr.ticket = Some(tower_key());
        pr.merged_at = Some(time(MERGED_AT));
        pr.staging = staging;
        Context::PullRequest(pr)
    }

    fn slack_reply(from_me: bool, second: i64) -> Context {
        Context::Slack(SlackThread {
            skipped: 0,
            channel_id: "C-TOWERS".to_owned(),
            channel_name: "tower-planning".to_owned(),
            kind: ChannelKind::Channel,
            thread_ts: "1784548800.000100".to_owned(),
            permalink: "https://example.test/slack/towers".to_owned(),
            messages: vec![message(from_me, second)],
            ticket: Some(tower_key()),
        })
    }

    /// Builds the TWR-17 thread with every authored PR already shared
    fn ticket_thread(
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
        let threads = build_threads(
            &Input {
                contexts,
                marks: &marks,
                shared_for_review: &shared,
                jira_projects: &["TWR"],
                workflow: &WorkflowConfig::default(),
                auto_transitions: &auto_transitions,
                auto_settle_on_merge: on_merge,
            },
            time(20),
        );
        assert_eq!(threads.len(), 1);
        assert_some!(threads.into_iter().next())
    }

    #[derive(Debug, Clone, Copy)]
    enum Move {
        Nothing,
        Manual,
        Automatic,
    }

    #[rstest]
    #[case::pending(&[Staging::Pending], None, Move::Nothing, Turn::Theirs, ThreadState::Settled { at: time(MERGED_AT) })]
    #[case::deployed_and_pending(&[Staging::Deployed, Staging::Pending], None, Move::Nothing, Turn::Theirs, ThreadState::Settled { at: time(MERGED_AT) })]
    #[case::deployed(&[Staging::Deployed], None, Move::Automatic, Turn::Theirs, ThreadState::Settled { at: time(MERGED_AT) })]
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
    #[case::in_qa("QA", None, None, true, ThreadState::Settled { at: time(MERGED_AT) })]
    #[case::on_merge_off("QA", None, None, false, ThreadState::Waiting)]
    #[case::reply_after_merge("QA", Some(slack_reply(false, 15)), None, true, ThreadState::Todo)]
    #[case::own_reply_after_merge("QA", Some(slack_reply(true, 15)), None, true, ThreadState::Settled { at: time(MERGED_AT) })]
    #[case::manual_transition("In review", None, None, true, ThreadState::Inbox)]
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
}
