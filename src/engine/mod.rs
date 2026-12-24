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
//! the user spoke last or it is empty. A direct message, or a message that
//! mentions the user, after the user's last reply makes it a new ask again.
//! Attached notes are informational. Standalone notes are the user's move.
//!
//! The user can place a context by hand, which overrides the grouping above. A
//! moved ticket takes its whole work item along: everything grouped under it,
//! including attached notes, joins the target. The target's own snooze or
//! settled mark and tab order win; the merged item's mark stays saved and
//! applies again once the ticket goes back. Context statuses travel with their
//! contexts. Any other moved context goes alone.
//!
//! A work item with several tickets takes its title and status actions from the
//! ticket it is named after, or else from the first one. A ticket the user
//! added by hand that is assigned to someone else is someone else's move until
//! done, never offers status actions, and asks only through a comment that
//! mentions the user after it was added.
//!
//! A context carries an ask while it is a new ask, or while a ticket comment
//! or review comment mentions the user after the user's last comment there.
//! A status the user set on a context replaces its turn and clears its ask
//! until someone else writes there after it was set or its derived turn
//! changes. A thread with an ask and nothing that is the user's move is to do.
//!
//! A ticket in a thread with an authored PR is past review in the after-merge
//! status, or once one of those PRs has merged and it is in progress in a
//! status that is neither the start nor the review status, such as `Ready for
//! production`. tocca never moves such a ticket.
//!
//! An open, non-draft authored PR can prompt a share to the review channel and,
//! unless the ticket is past review, a ticket transition to the review status.
//! Open authored PRs stacked on one another's branches share as one stack from
//! every thread that holds a member, until any member is shared; after that,
//! the rest share one by one. A ticket that is not done and not past review
//! moves to the after-merge status once all its authored PRs have merged.
//! While any of those PRs waits for staging, nothing is offered. Once at least
//! one has reached staging and no attempt was recorded for the latest merge,
//! the transition is automatic; otherwise it is a manual action. A recorded
//! attempt covers a failed automatic move and a ticket sent back from QA.
//! Each authored draft offers to mark it ready for review and share it in one
//! step, alone or, until a member is shared, with its whole stack. One already
//! shared is only marked ready. These offers wait for the user to finish the
//! draft, so they are not actions and change nothing else.
//! A manual status fix makes the ticket the user's move, and any action makes
//! the thread the user's move. Automatic transitions are neither. A ticket
//! past review, or one waiting on staging or an automatic move, is someone
//! else's move.
//!
//! With auto-settle on merge, a thread whose authored PRs have all merged or
//! closed, with at least one merged, counts as settled at the latest merge
//! unless it has an active snooze or a later settled mark. It does not settle
//! this way while one of the user's tickets in it is neither done nor past
//! review, so it stays in view until that ticket moves on.
//!
//! An active snooze takes precedence. A settled mark survives until a
//! newer ask, newer activity in a context that is the user's move, or any newer
//! activity while the thread offers an action. A ticket that moves on does not
//! bring back an older ask. After the user settles an item or marks a Slack
//! channel conversation done, replies in the dismissed conversations stay quiet
//! until someone directly mentions the user. DMs and automatic settlement still follow ordinary replies.
//! Otherwise, actionable threads are in the inbox, threads whose only open
//! asks are new are to do, all-done threads are settled, and the rest are
//! waiting. A ticket the user marked done that Jira has not closed keeps
//! its thread waiting instead of settled.
//!
//! The user can put a work item in Waiting by hand, with an optional
//! reminder. It holds over whatever the contexts say, Finish draft or
//! Continue included, and keeps their turns, asks, and unread state. It ends
//! when someone else writes or reviews in the item after it was set, when
//! something asks the user that did not when it was set (a context newly
//! the user's move or a new ask, failing checks, an approval or requested
//! changes, or a new one-click fix), or when the item settles. Edits,
//! pushes, and unchanged fetches do not end it. A snooze or settled mark
//! replaces it. While it holds, the item is waiting until the reminder is
//! due and in the inbox after.
//!
//! An item in the inbox only for its own ongoing work, such as an
//! in-progress ticket or a draft pull request, suggests Waiting when the
//! user's own message is the last word in one of its Slack threads or ticket
//! comments, ends in a question mark, and is newer than anything someone
//! else wrote in the item. Anything else that asks the user leaves the
//! choice to them.
//!
//! A context is unread while someone else wrote in it after the user last
//! read it, or after the user marked it unread. Only sources with real times
//! of other people's writing count: Slack messages, Jira comments, pull
//! request review comments that wait on the user, and reviews of the user's
//! own pull requests, with or without comments. Jira status changes and
//! edits, pushes, and checks have no such time and do not count. A new ask,
//! such as a ticket assigned to the user or a review request, counts from its
//! context's last update, since neither source says when it arrived, and only
//! until the user first reads the context, since edits move that update too.
//! A review requested again on a pull request the user already read therefore
//! does not show as unread. The user's own latest Slack message or Jira
//! comment counts as reading everything before it in that context. A pull
//! request review thread the user replied to no longer waits on them, so it
//! stops counting, and notes are never unread. Activity before
//! [`ReadState::since`] counts as read, and quieted Slack channel
//! conversations do not become unread automatically (an explicit unread mark
//! still holds). Unread state never changes a turn, an ask, or a thread's
//! state.
//!
//! Titles prefer the ticket, PR, first Slack message, and note in that order.
//! A message title takes up to 80 Unicode characters, including an ellipsis
//! when shortened. An empty Slack thread can fall back to its channel name.
//! The first PR's repository or first Slack channel supplies the project.
//! An empty Slack thread uses its root timestamp when available. Threads sort
//! by their latest context update, newest first, then by ID.

mod grouping;
mod presentation;
mod stacks;
mod turns;
mod waits;
mod workflow;

pub use crate::engine::{
    turns::{asks, incoming_at, latest_activity, slack_turn},
    waits::wait_signals,
    workflow::{WorkflowConfig, latest_merge},
};
use crate::{
    domain::{
        Action, Context, ContextMark, ContextStatus, Mark, Placement, ReadMark, ReadState,
        StatusCategory, Thread, ThreadContext, ThreadId, ThreadState, Ticket, TicketKey, Turn,
        Wait,
    },
    engine::{
        grouping::group_contexts,
        presentation::{context_active_at, context_updated_at, project, title},
        stacks::{StackActions, build_stack_actions},
        turns::{
            MessageActivity, context_turn, holds_at, quiet_channel_since, unread_since, with_mark,
        },
        waits::{unanswered_question, with_wait},
        workflow::{
            AuthoredPrSummary, TicketStep, collect_thread_actions, ready_actions, ticket_step,
        },
    },
};
use jiff::Timestamp;
use std::collections::{HashMap, HashSet};

/// Snapshot used to derive threads without reading any sources or storage
#[derive(Debug)]
pub struct Input<'a> {
    pub contexts: &'a [Context],
    pub marks: &'a HashMap<ThreadId, Mark>,
    /// Work items the user put in Waiting by hand
    pub waits: &'a HashMap<ThreadId, Wait>,
    /// Statuses set on single contexts, by [`Context::key`]
    pub context_marks: &'a HashMap<String, ContextMark>,
    /// IDs from [`ThreadId::for_shared_pull_request`], even for PRs grouped under tickets
    pub shared_for_review: &'a HashSet<ThreadId>,
    pub jira_projects: &'a [&'a str],
    pub workflow: &'a WorkflowConfig,
    /// The latest merge time each ticket's automatic transition was attempted for
    pub auto_transitions: &'a HashMap<TicketKey, Timestamp>,
    /// Settle a thread once its authored pull requests merge and its tickets move on
    pub auto_settle_on_merge: bool,
    /// Where the user put contexts by hand, by [`Context::key`]
    pub placements: &'a HashMap<String, Placement>,
    pub reads: &'a ReadState,
}

/// Builds the current threads. Pass the snapshot time to evaluate snoozes
#[must_use]
pub fn build_threads(input: &Input<'_>, now: Timestamp) -> Vec<Thread> {
    build_threads_from_slices(input, &[input.contexts], now)
}

/// Builds the current threads from pre-partitioned context slices without
/// concatenating them into a single buffer.
#[must_use]
pub(crate) fn build_threads_from_slices(
    input: &Input<'_>,
    context_slices: &[&[Context]],
    now: Timestamp,
) -> Vec<Thread> {
    let mut key_buf = String::new();
    let (share_stacks, ready_stacks) =
        build_stack_actions(context_slices, input.shared_for_review, &mut key_buf);
    let mut threads = group_contexts(context_slices, input.jira_projects, input.placements)
        .into_iter()
        .map(|(id, contexts)| {
            build_thread(
                id,
                &contexts,
                input,
                (&share_stacks, &ready_stacks),
                now,
                &mut key_buf,
            )
        })
        .collect::<Vec<_>>();
    threads.sort_unstable_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    threads
}

struct EvaluatedContexts {
    contexts: Vec<ThreadContext>,
    latest_others: Option<Timestamp>,
    latest_active: Option<Timestamp>,
    latest_updated: Option<Timestamp>,
    latest_call: Option<Timestamp>,
    has_unmoved_ticket: bool,
}

fn evaluate_contexts(
    id: &ThreadId,
    contexts: &[&Context],
    (ticket, step): (Option<&Ticket>, &TicketStep),
    authored: &AuthoredPrSummary,
    stored: Option<Mark>,
    input: &Input<'_>,
    key_buf: &mut String,
) -> EvaluatedContexts {
    let mut evaluated = EvaluatedContexts {
        contexts: Vec::with_capacity(contexts.len()),
        latest_others: None,
        latest_active: None,
        latest_updated: None,
        latest_call: None,
        has_unmoved_ticket: false,
    };
    for &context in contexts {
        let own_step = match context {
            Context::Ticket(this) if ticket.is_some_and(|ticket| ticket.key == this.key) => step,
            Context::Ticket(this) if input.workflow.is_past_review(this, authored) => {
                &TicketStep::Waiting
            }
            _ => &TicketStep::None,
        };
        if let Context::Ticket(this) = context
            && !this.not_mine
            && this.category != StatusCategory::Done
            && !input.workflow.is_past_review(this, authored)
        {
            evaluated.has_unmoved_ticket = true;
        }
        let auto = context_turn(context, id, authored.has_open_pr(), own_step);
        let (mark, placement, read) = lookup_context_state(context, input, key_buf);
        let mut activity = MessageActivity::of(context);
        evaluated.latest_others = evaluated.latest_others.max(activity.others);
        let mark = mark.filter(|mark| holds_at(context, auto, mark, activity.incoming));
        let quiet_since = quiet_channel_since(context, stored, mark);
        let context_active = context_active_at(context, quiet_since);
        evaluated.latest_active = evaluated.latest_active.max(context_active);
        evaluated.latest_updated = evaluated.latest_updated.max(context_updated_at(context));
        let turn = if quiet_since.is_some() {
            activity.others = None;
            Turn::Done
        } else {
            auto
        };
        let mut thread_context =
            with_mark(context, turn, mark, placement, activity.unanswered_mention);
        evaluated.latest_call = evaluated
            .latest_call
            .max(called_at(&thread_context, context_active));
        thread_context.unread = unread_since(
            context,
            thread_context.ask,
            input.reads.since,
            read,
            activity,
        );
        evaluated.contexts.push(thread_context);
    }
    evaluated
}

fn build_thread(
    id: ThreadId,
    contexts: &[&Context],
    input: &Input<'_>,
    (share_stacks, ready_stacks): (&StackActions<'_>, &StackActions<'_>),
    now: Timestamp,
    key_buf: &mut String,
) -> Thread {
    let ticket = leading_ticket(&id, contexts);
    let authored = AuthoredPrSummary::of(contexts);
    let step = ticket
        .filter(|ticket| !ticket.not_mine)
        .map_or(TicketStep::None, |ticket| {
            ticket_step(ticket, &authored, input)
        });
    let stored = input.marks.get(&id).copied();
    let EvaluatedContexts {
        contexts: thread_contexts,
        latest_others,
        latest_active,
        latest_updated,
        latest_call,
        has_unmoved_ticket,
    } = evaluate_contexts(
        &id,
        contexts,
        (ticket, &step),
        &authored,
        stored,
        input,
        key_buf,
    );
    let (manual, automatic) = step.into_actions();
    let actions = collect_thread_actions(
        contexts,
        &authored,
        manual,
        share_stacks,
        input.shared_for_review,
        key_buf,
    );
    let updated_at = latest_updated.unwrap_or(Timestamp::UNIX_EPOCH);
    // Settling hides the thread, so a ticket still to be moved on, by hand or
    // once its code is on staging, keeps it in view
    let settled_on_merge = authored
        .merged_at
        .filter(|_| input.auto_settle_on_merge && authored.all_finished() && !has_unmoved_ticket);
    let mark = with_merge_settle(stored, settled_on_merge, now);
    let active_at = latest_active.unwrap_or(updated_at);
    let derived = thread_state(
        &thread_contexts,
        &actions,
        mark,
        active_at,
        latest_call,
        now,
    );
    let wait = input.waits.get(&id).filter(|_| stored.is_none());
    let (state, waiting) = with_wait(
        derived,
        wait,
        &thread_contexts,
        &actions,
        latest_others,
        now,
        key_buf,
    );
    let asked = if waiting.is_none() && state == ThreadState::Inbox && actions.is_empty() {
        unanswered_question(&thread_contexts, latest_others)
    } else {
        None
    };

    Thread {
        id,
        title: title(contexts, ticket),
        project: project(contexts),
        contexts: thread_contexts,
        state,
        actions,
        automatic,
        ready: ready_actions(
            contexts,
            &authored,
            ready_stacks,
            input.shared_for_review,
            key_buf,
        ),
        waiting,
        asked,
        updated_at,
    }
}

/// The ticket the thread `id` is named after, or else the first one
fn leading_ticket<'a>(id: &ThreadId, contexts: &[&'a Context]) -> Option<&'a Ticket> {
    let named = id.as_str().strip_prefix("ticket:");
    let mut first = None;
    for context in contexts {
        if let Context::Ticket(ticket) = context {
            if named == Some(ticket.key.as_str()) {
                return Some(ticket);
            }
            first.get_or_insert(ticket);
        }
    }
    first
}

fn lookup_context_state<'a>(
    context: &Context,
    input: &Input<'a>,
    key_buf: &mut String,
) -> (
    Option<&'a ContextMark>,
    Option<&'a Placement>,
    Option<&'a ReadMark>,
) {
    if input.context_marks.is_empty()
        && input.placements.is_empty()
        && input.reads.contexts.is_empty()
    {
        return (None, None, None);
    }
    context.write_key(key_buf);
    let key = key_buf.as_str();
    (
        input.context_marks.get(key),
        input.placements.get(key),
        input.reads.contexts.get(key),
    )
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

/// When `context`, last active at `active_at`, last called for the user
fn called_at(context: &ThreadContext, active_at: Option<Timestamp>) -> Option<Timestamp> {
    if context.turn == Turn::Mine {
        active_at
    } else {
        context.ask
    }
}

/// `latest_call` is the latest [`called_at`] among `contexts`. Only that
/// reopens a settled thread without actions, so a ticket that moves on does not.
fn thread_state(
    contexts: &[ThreadContext],
    actions: &[Action],
    mark: Option<Mark>,
    active_at: Timestamp,
    latest_call: Option<Timestamp>,
    now: Timestamp,
) -> ThreadState {
    let mut is_my_move = !actions.is_empty();
    let mut is_new = false;
    let mut all_done = true;
    for context in contexts {
        is_my_move |= context.turn == Turn::Mine;
        is_new |= context.turn == Turn::New || context.ask.is_some();
        // Marking a ticket done here does not close it in Jira
        let still_open = context.manual == Some(ContextStatus::Done)
            && matches!(&context.context, Context::Ticket(ticket) if ticket.category != StatusCategory::Done);
        all_done &= context.turn == Turn::Done && !still_open;
    }
    // An action comes from the whole thread, so any activity can reopen it
    let reopened_at = if actions.is_empty() {
        latest_call
    } else {
        Some(active_at)
    };
    match mark {
        Some(Mark::Snoozed { until }) if until > now => return ThreadState::Snoozed { until },
        Some(Mark::Settled { at }) if reopened_at.is_none_or(|reopened_at| reopened_at <= at) => {
            return ThreadState::Settled { at };
        }
        _ => {}
    }

    if is_my_move {
        ThreadState::Inbox
    } else if is_new {
        ThreadState::Todo
    } else if all_done {
        ThreadState::Settled { at: active_at }
    } else {
        ThreadState::Waiting
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{
            ChannelKind, Checks, Message,
            PrRole::{self, Author},
            PrState::{self, Draft, Merged, Open},
            PullRequest, SlackThread, Staging,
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
}
