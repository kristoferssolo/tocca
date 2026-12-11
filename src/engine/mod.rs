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
//! (including drafts). Backlog tickets wait, and completed tickets are done.
//! Open authored PRs are the user's move when they are drafts, need a reply,
//! have requested changes or failing checks, or are approved. Open review
//! requests are the user's move while requested. Closed and merged PRs are
//! done. Slack follows the last speaker, and empty Slack threads are done.
//! Attached notes are informational. Standalone notes are the user's move.
//!
//! An open, non-draft authored PR can prompt a ticket transition to the review
//! status or a share to the review channel. A ticket can move to the after-merge
//! status once all its authored PRs have merged. A status fix makes the ticket
//! the user's move, and any action makes the thread the user's move.
//!
//! An active snooze takes precedence. A settled mark survives until newer
//! activity makes the thread the user's move. Otherwise, actionable threads
//! are in the inbox, all-done threads are settled, and the rest are waiting.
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
        Action, Checks, Context, Mark, PrRole, PrState, PullRequest, ReviewDecision,
        StatusCategory, Thread, ThreadContext, ThreadId, ThreadState, Ticket, Turn,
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
    let transition =
        ticket.and_then(|ticket| ticket_transition(ticket, &authored_prs, input.workflow));
    let thread_contexts: Vec<_> = contexts
        .iter()
        .map(|&context| ThreadContext {
            context: context.clone(),
            turn: context_turn(context, &id, has_open_pr, transition.is_some()),
        })
        .collect();
    let actions: Vec<_> = transition
        .into_iter()
        .chain(
            authored_prs
                .into_iter()
                .filter_map(|pr| share_for_review(pr, input.shared_for_review)),
        )
        .collect();
    let updated_at = updated_at(contexts);
    let state = thread_state(
        &thread_contexts,
        &actions,
        input.marks.get(&id).copied(),
        updated_at,
        now,
    );

    Thread {
        id,
        title: title(contexts, ticket),
        project: project(contexts),
        contexts: thread_contexts,
        state,
        actions,
        updated_at,
    }
}

fn context_turn(context: &Context, id: &ThreadId, has_open_pr: bool, has_transition: bool) -> Turn {
    match context {
        Context::Ticket(ticket) => match ticket.category {
            StatusCategory::Done => Turn::Done,
            _ if has_transition => Turn::Mine,
            StatusCategory::InProgress if !has_open_pr => Turn::Mine,
            _ => Turn::Theirs,
        },
        Context::PullRequest(pr) => pr_turn(pr),
        Context::Slack(slack) => slack.messages.last().map_or(Turn::Done, |message| {
            if message.from_me {
                Turn::Theirs
            } else {
                Turn::Mine
            }
        }),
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
        PrRole::Reviewer { requested: true } => Turn::Mine,
        _ => Turn::Theirs,
    }
}

fn ticket_transition(
    ticket: &Ticket,
    authored_prs: &[&PullRequest],
    workflow: &WorkflowConfig,
) -> Option<Action> {
    let to_status = if ticket.category == StatusCategory::InProgress
        && ticket.status != workflow.review_status
        && authored_prs.iter().any(|pr| pr.state == PrState::Open)
    {
        &workflow.review_status
    } else if ticket.category != StatusCategory::Done
        && ticket.status != workflow.after_merge_status
        && !authored_prs.is_empty()
        && authored_prs.iter().all(|pr| pr.state == PrState::Merged)
    {
        &workflow.after_merge_status
    } else {
        return None;
    };

    Some(Action::TransitionTicket {
        key: ticket.key.clone(),
        to_status: to_status.clone(),
    })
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
    let is_my_move =
        !actions.is_empty() || contexts.iter().any(|context| context.turn == Turn::Mine);
    match mark {
        Some(Mark::Snoozed { until }) if until > now => return ThreadState::Snoozed { until },
        Some(Mark::Settled { at }) if updated_at <= at || !is_my_move => {
            return ThreadState::Settled { at };
        }
        _ => {}
    }

    if is_my_move {
        ThreadState::Inbox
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
        Checks::{Failing, Passing},
        Message, Person,
        PrRole::{Author, Reviewer},
        PrState::{Closed, Draft, Merged, Open},
        ReviewDecision::{Approved, ChangesRequested, Pending},
        Staging, TicketKey,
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
    #[case::review_requested(Reviewer { requested: true }, Open, Passing, Pending, false, Turn::Mine)]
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
    #[case::backlog(StatusCategory::ToDo, "Queued", &[], Turn::Theirs, None)]
    #[case::in_progress(StatusCategory::InProgress, "Building", &[], Turn::Mine, None)]
    #[case::done(StatusCategory::Done, "Done", &[], Turn::Done, None)]
    #[case::draft(StatusCategory::InProgress, "Building", &[Draft], Turn::Theirs, None)]
    #[case::needs_review_status(StatusCategory::InProgress, "Building", &[Open], Turn::Mine, Some("In review"))]
    #[case::already_in_review(StatusCategory::InProgress, "In review", &[Open], Turn::Theirs, None)]
    #[case::backlog_open_pr(StatusCategory::ToDo, "Queued", &[Open], Turn::Theirs, None)]
    #[case::done_open_pr(StatusCategory::Done, "Done", &[Open], Turn::Done, None)]
    #[case::partially_merged(StatusCategory::InProgress, "In review", &[Merged, Open], Turn::Theirs, None)]
    #[case::one_closed_unmerged(StatusCategory::InProgress, "In review", &[Merged, Closed], Turn::Mine, None)]
    #[case::all_merged(StatusCategory::InProgress, "In review", &[Merged, Merged], Turn::Mine, Some("QA"))]
    #[case::already_in_qa(StatusCategory::InProgress, "QA", &[Merged], Turn::Mine, None)]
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
}
