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
//! A direct message from Jira's Slack app that reports a change of status,
//! description, or attachments, or a comment that does not mention the user,
//! is informational: it stays visible, but is passed over here as if it were
//! not there, reopens no settled item, ends no wait, and is unread only when
//! the user marks it so. The ticket shows the comment itself. One that reports
//! an assigned or new ticket is a new ask until that ticket is done, and one
//! that reports a comment mentioning the user is a new ask until the user
//! comments on that ticket after it or the ticket is done. Any wording tocca
//! does not know is an ordinary message. Attached notes are informational.
//! Standalone notes are the user's move.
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
//! A manual status fix makes the ticket the user's move, and any action makes
//! the thread the user's move. Automatic transitions are neither. A ticket
//! past review, or one waiting on staging or an automatic move, is someone
//! else's move.
//!
//! With auto-settle on merge, a thread whose authored PRs have all merged or
//! closed, with at least one merged, counts as settled at the latest merge
//! unless it offers an action, has an active snooze, or has a later settled
//! mark.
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
mod waits;

pub use crate::engine::waits::wait_signals;
use crate::{
    domain::{
        Action, ChannelKind, Checks, Context, ContextMark, ContextStatus, JiraNotice, Mark,
        Message, Placed, Placement, PrRole, PrState, PullRequest, ReadMark, ReadState,
        ReviewDecision, SlackThread, Staging, StatusCategory, Thread, ThreadContext, ThreadId,
        ThreadState, Ticket, TicketKey, Turn, Wait,
    },
    engine::{
        grouping::group_contexts,
        presentation::{context_active_at, project, title, updated_at},
        stacks::share_stack_actions,
        waits::{unanswered_question, with_wait},
    },
};
use jiff::Timestamp;
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
};

/// Jira status names used by the transition actions
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowConfig {
    pub review_status: String,
    pub after_merge_status: String,
    /// Where Start moves a ticket that is still to do
    pub start_status: String,
}

impl Default for WorkflowConfig {
    fn default() -> Self {
        Self {
            review_status: "In review".to_owned(),
            after_merge_status: "QA".to_owned(),
            start_status: "In Progress".to_owned(),
        }
    }
}

impl WorkflowConfig {
    /// Whether `ticket`, in a thread with the `authored` pull requests, has
    /// moved past review: it is in the after-merge status, or one of them
    /// merged and it is in progress in a status not configured here, such as
    /// `Ready for production`
    fn is_past_review(&self, ticket: &Ticket, authored: &AuthoredPrSummary) -> bool {
        authored.any() && same_status(&ticket.status, &self.after_merge_status)
            || authored.any_merged()
                && ticket.category == StatusCategory::InProgress
                && !same_status(&ticket.status, &self.start_status)
                && !same_status(&ticket.status, &self.review_status)
    }
}

/// Ignores case, as choosing a Jira transition does
fn same_status(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// Snapshot used to derive threads without reading any sources or storage
#[derive(Debug)]
pub struct Input<'a> {
    pub contexts: &'a [Context],
    pub marks: &'a HashMap<ThreadId, Mark>,
    /// Work items the user put in Waiting by hand
    pub waits: &'a HashMap<ThreadId, Wait>,
    /// Statuses set on single contexts, by [`Context::key`]
    pub context_marks: &'a HashMap<String, ContextMark>,
    /// IDs from [`ThreadId::for_pull_request`], even for PRs grouped under tickets
    pub shared_for_review: &'a HashSet<ThreadId>,
    pub jira_projects: &'a [&'a str],
    pub workflow: &'a WorkflowConfig,
    /// The latest merge time each ticket's automatic transition was attempted for
    pub auto_transitions: &'a HashMap<TicketKey, Timestamp>,
    /// Settle a thread when its authored pull requests merge
    pub auto_settle_on_merge: bool,
    /// Where the user put contexts by hand, by [`Context::key`]
    pub placements: &'a HashMap<String, Placement>,
    pub reads: &'a ReadState,
}

/// Builds the current threads. Pass the snapshot time to evaluate snoozes
#[must_use]
pub fn build_threads(input: &Input<'_>, now: Timestamp) -> Vec<Thread> {
    let mut key_buf = String::new();
    let share_stacks = share_stack_actions(input.contexts, input.shared_for_review);
    let done_tickets = DoneTickets::new(input);
    let mut threads = group_contexts(input.contexts, input.jira_projects, input.placements)
        .into_iter()
        .map(|(id, contexts)| {
            build_thread(
                id,
                &contexts,
                input,
                &share_stacks,
                &done_tickets,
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

#[derive(Default)]
struct AuthoredPrSummary {
    flags: u8,
    merged_at: Option<Timestamp>,
}

impl AuthoredPrSummary {
    const ANY: u8 = 1 << 0;
    const HAS_OPEN_PR: u8 = 1 << 1;
    const HAS_OPEN_NON_DRAFT: u8 = 1 << 2;
    const HAS_NON_MERGED: u8 = 1 << 3;
    const HAS_UNFINISHED: u8 = 1 << 4;
    const STAGING_PENDING: u8 = 1 << 5;
    const STAGING_DEPLOYED: u8 = 1 << 6;
    const HAS_MERGED: u8 = 1 << 7;

    fn of(contexts: &[&Context]) -> Self {
        let mut summary = Self::default();
        for context in contexts {
            let Context::PullRequest(pr) = context else {
                continue;
            };
            if pr.role != PrRole::Author {
                continue;
            }
            summary.flags |= Self::ANY;
            match pr.state {
                PrState::Draft => {
                    summary.flags |=
                        Self::HAS_OPEN_PR | Self::HAS_NON_MERGED | Self::HAS_UNFINISHED;
                }
                PrState::Open => {
                    summary.flags |= Self::HAS_OPEN_PR
                        | Self::HAS_OPEN_NON_DRAFT
                        | Self::HAS_NON_MERGED
                        | Self::HAS_UNFINISHED;
                }
                PrState::Merged => {
                    summary.flags |= Self::HAS_MERGED;
                    if let Some(merged_at) = pr.merged_at {
                        summary.merged_at = Some(
                            summary
                                .merged_at
                                .map_or(merged_at, |latest| latest.max(merged_at)),
                        );
                    }
                }
                PrState::Closed => {
                    summary.flags |= Self::HAS_NON_MERGED;
                }
            }
            match pr.staging {
                Staging::Pending => summary.flags |= Self::STAGING_PENDING,
                Staging::Deployed => summary.flags |= Self::STAGING_DEPLOYED,
                Staging::Untracked => {}
            }
        }
        summary
    }

    const fn has(&self, flag: u8) -> bool {
        (self.flags & flag) != 0
    }

    const fn any(&self) -> bool {
        self.has(Self::ANY)
    }

    const fn has_open_pr(&self) -> bool {
        self.has(Self::HAS_OPEN_PR)
    }

    const fn has_open_non_draft(&self) -> bool {
        self.has(Self::HAS_OPEN_NON_DRAFT)
    }

    const fn any_merged(&self) -> bool {
        self.has(Self::HAS_MERGED)
    }

    const fn all_merged(&self) -> bool {
        !self.has(Self::HAS_NON_MERGED)
    }

    const fn all_finished(&self) -> bool {
        !self.has(Self::HAS_UNFINISHED)
    }

    const fn any_staging_pending(&self) -> bool {
        self.has(Self::STAGING_PENDING)
    }

    const fn any_staging_deployed(&self) -> bool {
        self.has(Self::STAGING_DEPLOYED)
    }
}

fn build_thread(
    id: ThreadId,
    contexts: &[&Context],
    input: &Input<'_>,
    share_stacks: &HashMap<(&str, u64), Action>,
    done_tickets: &DoneTickets<'_>,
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
    let mut thread_contexts = Vec::with_capacity(contexts.len());
    let mut latest_others: Option<Timestamp> = None;
    let mut latest_active: Option<Timestamp> = None;
    let mut latest_call: Option<Timestamp> = None;
    for &context in contexts {
        let own_step = match context {
            Context::Ticket(this) if ticket.is_some_and(|ticket| ticket.key == this.key) => &step,
            Context::Ticket(this) if input.workflow.is_past_review(this, &authored) => {
                &TicketStep::Waiting
            }
            _ => &TicketStep::None,
        };
        let auto = context_turn(context, &id, authored.has_open_pr(), own_step, done_tickets);
        let (mark, placement, read) = lookup_context_state(context, input, key_buf);
        let mut activity = MessageActivity::of(context);
        latest_others = latest_others.max(activity.others);
        let mark = mark.filter(|mark| holds_at(context, auto, mark, activity.incoming));
        let quiet_since = quiet_channel_since(context, stored, mark);
        let context_active = context_active_at(context, quiet_since);
        latest_active = latest_active.max(context_active);
        let turn = if quiet_since.is_some() {
            activity.others = None;
            Turn::Done
        } else {
            auto
        };
        let mut thread_context = with_mark(context, turn, mark, placement);
        latest_call = latest_call.max(called_at(&thread_context, context_active));
        thread_context.unread = unread_since(
            context,
            thread_context.ask,
            input.reads.since,
            read,
            activity,
        );
        thread_contexts.push(thread_context);
    }
    let (manual, automatic) = match step {
        TicketStep::Manual(action) => (Some(action), Vec::new()),
        TicketStep::Automatic(action) => (None, vec![action]),
        TicketStep::Waiting | TicketStep::None => (None, Vec::new()),
    };
    let actions = collect_thread_actions(
        contexts,
        &authored,
        manual,
        share_stacks,
        input.shared_for_review,
        key_buf,
    );
    let updated_at = updated_at(contexts);
    // A manual action outranks settling on merge, so a "Move to QA" stays visible
    let settled_on_merge = authored
        .merged_at
        .filter(|_| input.auto_settle_on_merge && authored.all_finished() && actions.is_empty());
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
        waiting,
        asked,
        updated_at,
    }
}

/// The ticket the thread `id` is named after, or else the first one
fn leading_ticket<'a>(id: &ThreadId, contexts: &[&'a Context]) -> Option<&'a Ticket> {
    let tickets = || {
        contexts.iter().filter_map(|context| match context {
            Context::Ticket(ticket) => Some(ticket),
            _ => None,
        })
    };
    tickets()
        .find(|ticket| id.as_str().strip_prefix("ticket:") == Some(ticket.key.as_str()))
        .or_else(|| tickets().next())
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

fn collect_thread_actions(
    contexts: &[&Context],
    authored: &AuthoredPrSummary,
    manual: Option<Action>,
    share_stacks: &HashMap<(&str, u64), Action>,
    shared_for_review: &HashSet<ThreadId>,
    key_buf: &mut String,
) -> Vec<Action> {
    let mut actions = manual.into_iter().collect::<Vec<_>>();
    if !authored.has_open_non_draft() {
        return actions;
    }
    for context in contexts {
        let Context::PullRequest(pr) = context else {
            continue;
        };
        if pr.role != PrRole::Author {
            continue;
        }
        if let Some(stack) = share_stacks.get(&(pr.repo.as_str(), pr.number)) {
            if !actions.contains(stack) {
                actions.push(stack.clone());
            }
        } else if let Some(action) = share_for_review(pr, shared_for_review, key_buf) {
            actions.push(action);
        }
    }
    actions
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
    thread
        .contexts
        .iter()
        .filter_map(|context| match &context.context {
            Context::PullRequest(pr)
                if pr.role == PrRole::Author && pr.state == PrState::Merged =>
            {
                pr.merged_at
            }
            _ => None,
        })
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

/// What the fetched tickets answer of Jira's direct messages, whichever work
/// item holds them, since the user can move a direct message away from its
/// ticket
struct DoneTickets<'a> {
    /// The tickets that are done
    keys: HashSet<&'a TicketKey>,
    /// The user's last comment on each ticket they commented on
    commented: HashMap<&'a TicketKey, Timestamp>,
    projects: &'a [&'a str],
}

impl<'a> DoneTickets<'a> {
    fn new(input: &Input<'a>) -> Self {
        let mut keys = HashSet::new();
        let mut commented = HashMap::new();
        for context in input.contexts {
            let Context::Ticket(ticket) = context else {
                continue;
            };
            if ticket.category == StatusCategory::Done {
                keys.insert(&ticket.key);
            }
            let mine = ticket.discussion.comments.iter();
            if let Some(at) = mine.filter(|comment| comment.from_me).map(|c| c.at).max() {
                commented.insert(&ticket.key, at);
            }
        }
        Self {
            keys,
            commented,
            projects: input.jira_projects,
        }
    }

    /// Whether `message` reports the assignment of a ticket that is done, or
    /// a mention on a ticket that is done or that the user commented on since
    fn finished(&self, slack: &SlackThread, message: &Message) -> bool {
        let Some(notice @ (JiraNotice::Assignment | JiraNotice::Mention)) = message.notice else {
            return false;
        };
        let found = TicketKey::find_in(&message.text, self.projects);
        let Some(key) = found.as_ref().or(slack.ticket.as_ref()) else {
            return false;
        };
        self.keys.contains(key)
            || notice == JiraNotice::Mention
                && self.commented.get(key).is_some_and(|&at| at > message.at)
    }
}

fn context_turn(
    context: &Context,
    id: &ThreadId,
    has_open_pr: bool,
    step: &TicketStep,
    done_tickets: &DoneTickets<'_>,
) -> Turn {
    match context {
        Context::Ticket(ticket) => match (ticket.category, step) {
            (StatusCategory::Done, _) => Turn::Done,
            _ if ticket.not_mine => Turn::Theirs,
            (_, TicketStep::Manual(_)) => Turn::Mine,
            (StatusCategory::InProgress, TicketStep::None) if !has_open_pr => Turn::Mine,
            (StatusCategory::ToDo, TicketStep::None) if !has_open_pr => Turn::New,
            _ => Turn::Theirs,
        },
        Context::PullRequest(pr) => pr_turn(pr),
        Context::Slack(slack) => {
            slack_turn_without(slack, |message| done_tickets.finished(slack, message))
        }
        Context::Note(note) if id.as_str().strip_prefix("note:") == Some(note.id.0.as_str()) => {
            Turn::Mine
        }
        Context::Note(_) => Turn::Done,
    }
}

/// The derived turn of a Slack conversation, taking every ticket as not done
/// yet. Having the last word is not waiting on anyone; a reply makes it the
/// user's move, unless it asks the user directly.
#[must_use]
pub fn slack_turn(slack: &SlackThread) -> Turn {
    slack_turn_without(slack, |_| false)
}

/// [`slack_turn`] passing over informational messages and those that are
/// `finished`
fn slack_turn_without(slack: &SlackThread, finished: impl Fn(&Message) -> bool) -> Turn {
    let last = slack
        .messages
        .iter()
        .rfind(|message| !message.is_informational() && !finished(message));
    match last {
        Some(message) if message.from_me => Turn::Done,
        None => Turn::Done,
        Some(_) if slack.kind == ChannelKind::DirectMessage => Turn::New,
        Some(_) => {
            let Some(last_mine) = slack.messages.iter().rposition(|message| message.from_me) else {
                return Turn::New;
            };
            let after_mine = slack
                .messages
                .get(last_mine.saturating_add(1)..)
                .unwrap_or_default();
            if after_mine.iter().any(|message| message.mentions_me) {
                Turn::New
            } else {
                Turn::Mine
            }
        }
    }
}

/// Messages after the user's last one
fn unanswered(messages: &[Message]) -> &[Message] {
    let start = messages
        .iter()
        .rposition(|message| message.from_me)
        .map_or(0, |mine| mine.saturating_add(1));
    messages.get(start..).unwrap_or_default()
}

/// The latest message someone else wrote that mentions the user and that the
/// user has not answered since
fn unanswered_mention(messages: &[Message]) -> Option<Timestamp> {
    unanswered(messages)
        .iter()
        .filter(|message| message.mentions_me && !message.from_me)
        .map(|message| message.at)
        .max()
}

/// Whether `context`, whose derived turn is `auto`, asks the user while no
/// status is set on it
#[must_use]
pub fn asks(context: &Context, auto: Turn) -> bool {
    ask_at(context, auto, None).is_some()
}

/// When `context`, whose derived turn is `auto`, started asking the user.
/// `placement` is where the user put it by hand, if they did.
fn ask_at(context: &Context, auto: Turn, placement: Option<&Placement>) -> Option<Timestamp> {
    let new = auto == Turn::New;
    match context {
        Context::Ticket(ticket) if ticket.not_mine => {
            let added_at = placement.and_then(|placement| placement.added_at);
            unanswered_mention(&ticket.discussion.comments)
                .filter(|&at| added_at.is_none_or(|added_at| at > added_at))
        }
        Context::Ticket(ticket) => new
            .then_some(ticket.updated_at)
            .max(unanswered_mention(&ticket.discussion.comments)),
        Context::PullRequest(pr) => new
            .then_some(pr.updated_at)
            .max(unanswered_mention(&pr.unanswered)),
        Context::Slack(slack) => new
            .then(|| {
                slack
                    .messages
                    .iter()
                    .rfind(|message| !message.is_informational())
                    .map(|message| message.at)
            })
            .flatten(),
        Context::Note(_) => None,
    }
}

/// The latest message someone else wrote in `context`, apart from
/// informational ones
#[must_use]
pub fn incoming_at(context: &Context) -> Option<Timestamp> {
    MessageActivity::of(context).incoming
}

/// The latest activity by someone else in `context` that unread state
/// counts: a message or review from someone else, or the arrival of its ask
#[must_use]
pub fn latest_activity(context: &ThreadContext) -> Option<Timestamp> {
    MessageActivity::of(&context.context)
        .others
        .max(context.ask)
}

#[derive(Clone, Copy, Default)]
struct MessageActivity {
    incoming: Option<Timestamp>,
    outgoing: Option<Timestamp>,
    /// Includes reviews without comments, which do not change the turn
    others: Option<Timestamp>,
}

impl MessageActivity {
    fn of(context: &Context) -> Self {
        let (messages, track_outgoing, reviewed_at) = match context {
            Context::Ticket(ticket) => (ticket.discussion.comments.as_slice(), true, None),
            // `unanswered` holds only review threads that wait on the user, and
            // a reply takes its thread out, so it never has the user's messages
            Context::PullRequest(pr) => (pr.unanswered.as_slice(), false, pr.reviewed_at),
            Context::Slack(slack) => (slack.messages.as_slice(), true, None),
            Context::Note(_) => return Self::default(),
        };
        let mut incoming: Option<Timestamp> = None;
        let mut outgoing: Option<Timestamp> = None;
        for message in messages {
            if message.is_informational() {
                continue;
            }
            if !message.from_me {
                incoming = incoming.max(Some(message.at));
            } else if track_outgoing {
                outgoing = outgoing.max(Some(message.at));
            }
        }
        Self {
            incoming,
            outgoing,
            others: incoming.max(reviewed_at),
        }
    }
}

/// When the user last read `context`, if it is unread. `ask` is the context's
/// [`ThreadContext::ask`], and activity before `since` counts as read.
fn unread_since(
    context: &Context,
    ask: Option<Timestamp>,
    since: Timestamp,
    read: Option<&ReadMark>,
    activity: MessageActivity,
) -> Option<Timestamp> {
    if matches!(context, Context::Note(_)) {
        return None;
    }
    let read_at = read
        .map_or(since, |read| read.read_at.max(since))
        .max(activity.outgoing.unwrap_or(since));
    if read.is_some_and(|read| read.unread) {
        return Some(read_at);
    }
    // A new ticket or review request has no arrival time, so its ask moves
    // with every edit. It counts only until the user first reads the
    // context, so an edit does not make a read ask unread again.
    let ask = ask.filter(|_| read.is_none());
    activity
        .others
        .max(ask)
        .filter(|&at| at > read_at)
        .map(|_| read_at)
}

/// Whether `slack` has a direct mention from someone else after `at`
fn has_mention_after(slack: &SlackThread, at: Timestamp) -> bool {
    slack.skipped_mention_at.is_some_and(|mention| mention > at)
        || slack.messages.iter().any(|message| {
            message.mentions_me
                && !message.from_me
                && !message.is_informational()
                && message.at > at
        })
}

/// Only explicit dismissals silence a channel. Slack retains the root even
/// when it trims replies, so a new conversation on the same ticket stays active.
fn quiet_channel_since(
    context: &Context,
    stored: Option<Mark>,
    mark: Option<&ContextMark>,
) -> Option<Timestamp> {
    let Context::Slack(slack) = context else {
        return None;
    };
    if slack.kind != ChannelKind::Channel {
        return None;
    }
    if let Some(Mark::Settled { at }) = stored
        && slack.messages.first().is_some_and(|root| root.at <= at)
        && !has_mention_after(slack, at)
    {
        return Some(at);
    }
    mark.filter(|mark| mark.status == ContextStatus::Done)
        .map(|mark| mark.at)
}

/// Whether `mark` still holds over a context whose derived turn is `auto`.
///
/// [`ContextStatus::Done`] on a [`ChannelKind::Channel`] Slack conversation
/// holds until someone else mentions the user directly after `mark.at`, even
/// when `auto` changes.
#[must_use]
pub fn mark_holds(context: &Context, auto: Turn, mark: &ContextMark) -> bool {
    holds_at(context, auto, mark, incoming_at(context))
}

fn holds_at(
    context: &Context,
    auto: Turn,
    mark: &ContextMark,
    incoming: Option<Timestamp>,
) -> bool {
    match context {
        Context::Note(_) => false,
        Context::Slack(slack)
            if mark.status == ContextStatus::Done && slack.kind == ChannelKind::Channel =>
        {
            !has_mention_after(slack, mark.at)
        }
        _ => mark.auto == auto && incoming.is_none_or(|at| at <= mark.at),
    }
}

fn with_mark(
    context: &Context,
    auto: Turn,
    mark: Option<&ContextMark>,
    placement: Option<&Placement>,
) -> ThreadContext {
    let manual = mark.map(|mark| mark.status);
    ThreadContext {
        context: context.clone(),
        turn: manual.map_or(auto, ContextStatus::turn),
        manual,
        ask: if manual.is_some() {
            None
        } else {
            ask_at(context, auto, placement)
        },
        placed: placement.map(|placement| {
            if placement.added_at.is_some() {
                Placed::Added
            } else {
                Placed::Moved
            }
        }),
        unread: None,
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

fn ticket_step(ticket: &Ticket, authored: &AuthoredPrSummary, input: &Input<'_>) -> TicketStep {
    let workflow = input.workflow;
    let transition = |to_status: &String| Action::TransitionTicket {
        key: ticket.key.clone(),
        to_status: to_status.clone(),
    };
    if ticket.category == StatusCategory::Done || !authored.any() {
        return TicketStep::None;
    }
    // A ticket already past review never moves back
    if workflow.is_past_review(ticket, authored) {
        return TicketStep::Waiting;
    }
    if ticket.category == StatusCategory::InProgress
        && !same_status(&ticket.status, &workflow.review_status)
        && authored.has_open_non_draft()
    {
        return TicketStep::Manual(transition(&workflow.review_status));
    }
    if !authored.all_merged() {
        return TicketStep::None;
    }
    if authored.any_staging_pending() {
        return TicketStep::Waiting;
    }

    let attempted = |latest| {
        input
            .auto_transitions
            .get(&ticket.key)
            .is_some_and(|&attempted| attempted >= latest)
    };
    let action = transition(&workflow.after_merge_status);
    match authored.merged_at {
        Some(latest) if authored.any_staging_deployed() && !attempted(latest) => {
            TicketStep::Automatic(action)
        }
        _ => TicketStep::Manual(action),
    }
}

fn share_for_review(
    pr: &PullRequest,
    shared: &HashSet<ThreadId>,
    key_buf: &mut String,
) -> Option<Action> {
    if pr.state != PrState::Open {
        return None;
    }
    if !shared.is_empty() {
        key_buf.clear();
        let _ = write!(key_buf, "pr:{}#{}", pr.repo, pr.number);
        if shared.contains(key_buf.as_str()) {
            return None;
        }
    }
    Some(Action::ShareForReview {
        repo: pr.repo.clone(),
        number: pr.number,
    })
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
            ChannelKind,
            Checks::{Failing, Passing},
            Message, Note, NoteId,
            PrRole::{Author, Reviewer},
            PrState::{Closed, Draft, Merged, Open},
            ReviewDecision::{Approved, ChangesRequested, Pending},
            SlackThread, Staging, TicketKey,
        },
        fixtures::builders,
    };
    use claims::{assert_ok, assert_some};
    use rstest::rstest;
    use std::slice;

    fn time(second: i64) -> Timestamp {
        assert_ok!(Timestamp::from_second(second))
    }

    fn pr(number: u64, role: PrRole, state: PrState) -> PullRequest {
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

    fn message(from_me: bool, second: i64) -> Message {
        Message {
            from_me,
            ..builders::message(
                &builders::person("pat", "Pat"),
                "How tall is the tower?",
                time(second),
            )
        }
    }

    fn ticket(key: &TicketKey, status: &str, category: StatusCategory) -> Context {
        builders::ticket(key, "Build a tower", (status, category), time(8))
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
    fn channel(said: &[(bool, i64)]) -> Context {
        let messages = said
            .iter()
            .map(|&(from_me, second)| message(from_me, second))
            .collect();
        slack(ChannelKind::Channel, "1.0", messages)
    }

    /// When `context` was last read while it is unread, with activity before
    /// second 5 counted as read and `read` stored for it
    fn unread_in(context: &Context, read: Option<(i64, bool)>) -> Option<Timestamp> {
        let reads = ReadState {
            since: time(5),
            contexts: read
                .map(|(second, unread)| {
                    (
                        context.key(),
                        ReadMark {
                            read_at: time(second),
                            unread,
                        },
                    )
                })
                .into_iter()
                .collect(),
        };
        let threads = build_threads(
            &Input {
                contexts: slice::from_ref(context),
                marks: &HashMap::new(),
                waits: &HashMap::new(),
                context_marks: &HashMap::new(),
                shared_for_review: &HashSet::new(),
                jira_projects: &["TWR"],
                workflow: &WorkflowConfig::default(),
                auto_transitions: &HashMap::new(),
                auto_settle_on_merge: true,
                placements: &HashMap::new(),
                reads: &reads,
            },
            time(30),
        );
        let thread = assert_some!(threads.into_iter().next());
        assert_some!(thread.contexts.into_iter().next()).unread
    }

    fn commented(comments: Vec<Message>) -> Context {
        let key = assert_some!(TicketKey::parse("TWR-1"));
        let mut context = ticket(&key, "In Progress", StatusCategory::InProgress);
        if let Context::Ticket(ticket) = &mut context {
            ticket.discussion.comments = comments;
        }
        context
    }

    fn reviewed(comments: Vec<Message>) -> Context {
        let mut pr = pr(1, Author, Open);
        pr.unanswered = comments;
        Context::PullRequest(pr)
    }

    fn approved(second: i64) -> Context {
        let mut pr = pr(1, Author, Open);
        pr.reviewed_at = Some(time(second));
        Context::PullRequest(pr)
    }

    #[rstest]
    #[case::slack_message_after_reading(channel(&[(false, 12)]), Some((10, false)), Some(10))]
    #[case::slack_message_before_reading(channel(&[(false, 12)]), Some((13, false)), None)]
    #[case::own_reply_reads_what_came_before(
        channel(&[(false, 12), (true, 14)]),
        Some((10, false)),
        None
    )]
    #[case::message_after_own_reply(channel(&[(true, 12), (false, 14)]), None, Some(12))]
    #[case::jira_comment_never_read(commented(vec![message(false, 12)]), None, Some(5))]
    #[case::jira_comment_before_first_launch(commented(vec![message(false, 4)]), None, None)]
    #[case::review_comment(reviewed(vec![message(false, 12)]), Some((10, false)), Some(10))]
    #[case::review_without_comments(approved(12), Some((10, false)), Some(10))]
    #[case::marked_unread_without_news(channel(&[(false, 8)]), Some((10, true)), Some(10))]
    #[case::status_change_without_comments(commented(Vec::new()), None, None)]
    fn unread_follows_what_others_wrote_after_reading(
        #[case] context: Context,
        #[case] read: Option<(i64, bool)>,
        #[case] expected: Option<i64>,
    ) {
        assert_eq!(unread_in(&context, read), expected.map(time));
    }

    #[test]
    fn a_new_ticket_is_unread_until_read_and_a_note_never_is() {
        let key = assert_some!(TicketKey::parse("TWR-1"));
        let mut new = ticket(&key, "To Do", StatusCategory::ToDo);
        assert_eq!(unread_in(&new, None), Some(time(5)));
        assert_eq!(unread_in(&new, Some((9, false))), None);
        if let Context::Ticket(ticket) = &mut new {
            ticket.updated_at = time(12);
        }
        assert_eq!(
            unread_in(&new, Some((9, false))),
            None,
            "an edit after reading is not news"
        );

        let note = Context::Note(Note {
            id: NoteId("note-1".to_owned()),
            thread: None,
            text: "Ask about the tower".to_owned(),
            created_at: time(12),
        });
        assert_eq!(unread_in(&note, Some((10, true))), None);
    }

    #[test]
    fn unread_changes_no_turn_ask_or_state() {
        let context = channel(&[(false, 12)]);
        let build = |reads: &ReadState| {
            build_threads(
                &Input {
                    contexts: slice::from_ref(&context),
                    marks: &HashMap::new(),
                    waits: &HashMap::new(),
                    context_marks: &HashMap::new(),
                    shared_for_review: &HashSet::new(),
                    jira_projects: &["TWR"],
                    workflow: &WorkflowConfig::default(),
                    auto_transitions: &HashMap::new(),
                    auto_settle_on_merge: true,
                    placements: &HashMap::new(),
                    reads,
                },
                time(30),
            )
        };
        let mut unread = build(&ReadState::default());
        let read = build(&ReadState {
            since: time(20),
            contexts: HashMap::new(),
        });
        let first = assert_some!(unread.first_mut());
        assert_eq!(assert_some!(first.contexts.first()).unread, Some(time(0)));
        assert_some!(first.contexts.first_mut()).unread = None;
        assert_eq!(unread, read);
    }

    #[rstest]
    #[case::draft(Author, Draft, Passing, Pending, false, Turn::Mine)]
    #[case::unanswered(Author, Open, Passing, Pending, true, Turn::Mine)]
    #[case::changes_requested(Author, Open, Passing, ChangesRequested, false, Turn::Mine)]
    #[case::failing_checks(Author, Open, Failing, Pending, false, Turn::Mine)]
    #[case::approved(Author, Open, Passing, Approved, false, Turn::Mine)]
    #[case::awaiting_review(Author, Open, Checks::Pending, Pending, false, Turn::Theirs)]
    #[case::merged(Author, Merged, Failing, Approved, true, Turn::Done)]
    #[case::review_requested(Reviewer { requested: true }, Open, Passing, Pending, false, Turn::New)]
    #[case::review_submitted(Reviewer { requested: false }, Open, Failing, ChangesRequested, true, Turn::Theirs)]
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
                shared_for_review: &HashSet::from([ThreadId::for_pull_request(
                    "example/blocks",
                    1,
                )]),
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

    fn said(from_me: bool, second: i64, mentions_me: bool) -> Message {
        Message {
            mentions_me,
            ..message(from_me, second)
        }
    }

    fn slack(kind: ChannelKind, thread_ts: &str, messages: Vec<Message>) -> Context {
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
    fn marked_thread(contexts: &[Context], context_marks: &[(&Context, ContextMark)]) -> Thread {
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
    fn dm(thread_ts: &str, second: i64, ticket: Option<&str>) -> Context {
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

    #[test]
    fn dm_messages_about_different_work_stay_apart_and_answer_on_their_own() {
        let first = dm("1.0", 10, Some("TWR-17"));
        let other_project = dm("2.0", 11, Some("TWR-18"));
        let unlinked = dm("3.0", 12, None);
        let same_ticket = dm("4.0", 13, Some("TWR-17"));
        let contexts = [
            ticket(&tower_key(), "Building", StatusCategory::InProgress),
            first.clone(),
            other_project,
            unlinked,
            same_ticket.clone(),
        ];
        let context_marks =
            HashMap::from([(first.key(), mark(ContextStatus::Done, Turn::New, 14))]);
        let threads = build_threads(
            &Input {
                contexts: &contexts,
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
        let mut ids = threads
            .iter()
            .map(|thread| thread.id.as_str())
            .collect::<Vec<_>>();
        ids.sort_unstable();
        assert_eq!(ids, ["slack:D-ADA/3.0", "ticket:TWR-17", "ticket:TWR-18"]);

        let tower = assert_some!(
            threads
                .iter()
                .find(|thread| thread.id == ThreadId::for_ticket(&tower_key()))
        );
        let dms = tower
            .contexts
            .iter()
            .filter(|context| matches!(context.context, Context::Slack(_)))
            .map(|context| (context.context.key(), context.turn, context.ask))
            .collect::<Vec<_>>();
        assert_eq!(
            dms,
            [
                (first.key(), Turn::Done, None),
                (same_ticket.key(), Turn::New, Some(time(13))),
            ]
        );
        // Active work stays in the inbox, open ask and all
        assert_eq!(tower.state, ThreadState::Inbox);
    }

    fn mark(status: ContextStatus, auto: Turn, second: i64) -> ContextMark {
        ContextMark {
            status,
            auto,
            at: time(second),
        }
    }

    #[rstest]
    #[case::channel_reply(ChannelKind::Channel, false, Turn::Mine, None)]
    #[case::channel_mention(ChannelKind::Channel, true, Turn::New, Some(12))]
    #[case::direct_message(ChannelKind::DirectMessage, false, Turn::New, Some(12))]
    #[case::group_reply(ChannelKind::Group, false, Turn::Mine, None)]
    fn direct_asks_after_a_reply_are_new_again(
        #[case] kind: ChannelKind,
        #[case] mentions_me: bool,
        #[case] expected: Turn,
        #[case] ask: Option<i64>,
    ) {
        let messages = vec![
            said(false, 10, false),
            said(true, 11, false),
            said(false, 12, mentions_me),
        ];
        let thread = marked_thread(&[slack(kind, "1.0", messages)], &[]);
        assert_eq!(thread.contexts[0].turn, expected);
        assert_eq!(thread.contexts[0].ask, ask.map(time));
    }

    #[rstest]
    #[case::unanswered_mention(&[(false, 9, false), (true, 10, false), (false, 12, true)], Some(12))]
    #[case::answered_mention(&[(false, 9, true), (true, 10, false)], None)]
    #[case::mention_then_chatter(&[(false, 9, true), (false, 11, false)], Some(9))]
    #[case::no_mention(&[(false, 9, false)], None)]
    fn ticket_comments_that_mention_the_user_ask_without_moving_active_work(
        #[case] comments: &[(bool, i64, bool)],
        #[case] ask: Option<i64>,
    ) {
        let Context::Ticket(mut active) =
            ticket(&tower_key(), "Building", StatusCategory::InProgress)
        else {
            panic!("expected a ticket");
        };
        active.discussion.comments = comments
            .iter()
            .map(|&(from_me, second, mentions_me)| said(from_me, second, mentions_me))
            .collect();
        let thread = marked_thread(&[Context::Ticket(active)], &[]);
        assert_eq!(thread.contexts[0].turn, Turn::Mine);
        assert_eq!(thread.contexts[0].ask, ask.map(time));
        assert_eq!(thread.state, ThreadState::Inbox);
    }

    #[test]
    fn a_mention_on_a_ticket_others_hold_makes_the_thread_to_do() {
        let Context::Ticket(mut in_qa) = ticket(&tower_key(), "QA", StatusCategory::InProgress)
        else {
            panic!("expected a ticket");
        };
        // Jira counts a comment as an update
        in_qa.updated_at = time(16);
        in_qa.discussion.comments = vec![said(false, 16, true)];
        let contexts = [Context::Ticket(in_qa), merged_pr(1, Staging::Untracked)];
        let thread = marked_thread(&contexts, &[]);
        assert_eq!(thread.state, ThreadState::Todo);
    }

    #[rstest]
    // Waiting for approval after posting links: holds even after own follow-ups
    #[case::waiting_survives_own_follow_up(&[(true, 10), (true, 12)], ContextStatus::Waiting, Turn::Done, 11, Turn::Theirs, true)]
    #[case::answer_ends_waiting(&[(true, 10), (false, 12)], ContextStatus::Waiting, Turn::Done, 11, Turn::Mine, false)]
    #[case::done_over_unanswered(&[(true, 9), (false, 10)], ContextStatus::Done, Turn::Mine, 11, Turn::Done, true)]
    #[case::channel_chatter_keeps_done(&[(true, 9), (false, 10), (false, 12)], ContextStatus::Done, Turn::Mine, 11, Turn::Done, true)]
    #[case::own_reply_ends_needs_reply(&[(false, 9), (true, 12)], ContextStatus::NeedsReply, Turn::New, 10, Turn::Done, false)]
    fn hand_set_statuses_follow_channel_replies(
        #[case] messages: &[(bool, i64)],
        #[case] status: ContextStatus,
        #[case] auto: Turn,
        #[case] at: i64,
        #[case] expected: Turn,
        #[case] holds: bool,
    ) {
        let messages = messages
            .iter()
            .map(|&(from_me, second)| message(from_me, second))
            .collect();
        let context = slack(ChannelKind::Channel, "1.0", messages);
        let thread = marked_thread(
            slice::from_ref(&context),
            &[(&context, mark(status, auto, at))],
        );
        assert_eq!(thread.contexts[0].turn, expected);
        assert_eq!(thread.contexts[0].manual, holds.then_some(status));
    }

    #[rstest]
    #[case::channel(ChannelKind::Channel, false, Turn::Done)]
    #[case::mention(ChannelKind::Channel, true, Turn::New)]
    #[case::dm(ChannelKind::DirectMessage, false, Turn::New)]
    #[case::group_dm(ChannelKind::Group, false, Turn::Mine)]
    fn a_reply_after_done_on_my_own_message(
        #[case] kind: ChannelKind,
        #[case] mention: bool,
        #[case] expected: Turn,
    ) {
        let context = slack(
            kind,
            "1.0",
            vec![message(true, 9), said(false, 12, mention)],
        );
        let done = mark(ContextStatus::Done, Turn::Done, 10);
        let thread = marked_thread(slice::from_ref(&context), &[(&context, done)]);
        let entry = &thread.contexts[0];
        assert_eq!(entry.turn, expected);
        assert_eq!(entry.manual.is_some(), expected == Turn::Done);
        assert_eq!(entry.unread.is_some(), expected != Turn::Done);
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

    #[test]
    fn statuses_of_sibling_conversations_stay_apart() {
        let asked = slack(ChannelKind::Channel, "1.0", vec![said(false, 10, true)]);
        let posted = slack(ChannelKind::Channel, "2.0", vec![said(true, 10, false)]);
        let contexts = [
            ticket(&tower_key(), "Building", StatusCategory::InProgress),
            asked,
            posted.clone(),
        ];
        let thread = marked_thread(
            &contexts,
            &[(&posted, mark(ContextStatus::Waiting, Turn::Done, 11))],
        );
        let turns = thread
            .contexts
            .iter()
            .map(|context| (context.turn, context.manual, context.ask.is_some()))
            .collect::<Vec<_>>();
        assert_eq!(
            turns,
            [
                (Turn::Mine, None, false),
                (Turn::New, None, true),
                (Turn::Theirs, Some(ContextStatus::Waiting), false),
            ]
        );
        assert_eq!(thread.state, ThreadState::Inbox);
    }

    #[test]
    fn taking_up_an_ask_moves_it_to_the_users_work() {
        let asked = slack(ChannelKind::Channel, "1.0", vec![said(false, 10, true)]);
        let thread = marked_thread(
            slice::from_ref(&asked),
            &[(&asked, mark(ContextStatus::NeedsReply, Turn::New, 11))],
        );
        assert_eq!(thread.contexts[0].turn, Turn::Mine);
        assert_eq!(thread.contexts[0].ask, None);
        assert_eq!(thread.state, ThreadState::Inbox);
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

    /// A Jira app direct message about `key`, as the Slack source maps it
    fn jira_dm(second: i64, notice: Option<JiraNotice>, key: &str) -> Context {
        let text = match notice {
            Some(JiraNotice::Update) => format!("Ann transitioned {key} from Review ⟶ Done"),
            Some(JiraNotice::Assignment) => format!("Ann assigned {key} from Unassigned ⟶ you"),
            Some(JiraNotice::Mention) => format!("Ann mentioned you in a comment on {key}"),
            None => format!("Ann updated {key}"),
        };
        let message = Message {
            text,
            notice,
            ..message(false, second)
        };
        slack(
            ChannelKind::DirectMessage,
            &format!("{second}.0"),
            vec![message],
        )
    }

    #[rstest]
    #[case::update(Some(JiraNotice::Update), ThreadState::Settled { at: time(MERGED_AT) })]
    #[case::assignment(Some(JiraNotice::Assignment), ThreadState::Settled { at: time(MERGED_AT) })]
    #[case::mention(Some(JiraNotice::Mention), ThreadState::Settled { at: time(MERGED_AT) })]
    #[case::unknown(None, ThreadState::Todo)]
    fn jira_notices_keep_a_finished_item_settled(
        #[case] notice: Option<JiraNotice>,
        #[case] expected: ThreadState,
    ) {
        let contexts = [
            ticket(&tower_key(), "Done", StatusCategory::Done),
            merged_pr(1, Staging::Untracked),
            jira_dm(15, notice, "TWR-17"),
        ];
        let mark = Some(Mark::Settled {
            at: time(MERGED_AT),
        });
        for mark in [None, mark] {
            let thread = ticket_thread(&contexts, mark, None, true);
            assert_eq!(thread.state, expected);
            assert_eq!(thread.contexts.len(), 3, "the message stays visible");
        }
    }

    #[rstest]
    #[case::update(Some(JiraNotice::Update), ThreadState::Settled { at: time(15) })]
    #[case::unknown(None, ThreadState::Todo)]
    fn a_jira_update_does_not_bring_back_an_ask_settled_before_it(
        #[case] notice: Option<JiraNotice>,
        #[case] expected: ThreadState,
    ) {
        let contexts = [
            ticket(&tower_key(), "Done", StatusCategory::Done),
            dm("1.0", 10, Some("TWR-17")),
            jira_dm(18, notice, "TWR-17"),
        ];
        let mark = Some(Mark::Settled { at: time(15) });
        let thread = ticket_thread(&contexts, mark, None, true);
        assert_eq!(thread.state, expected);
    }

    #[rstest]
    #[case::update(Some(JiraNotice::Update), None)]
    #[case::assignment(Some(JiraNotice::Assignment), Some(5))]
    #[case::mention(Some(JiraNotice::Mention), Some(5))]
    #[case::unknown(None, Some(5))]
    fn jira_updates_never_count_as_unread(
        #[case] notice: Option<JiraNotice>,
        #[case] expected: Option<i64>,
    ) {
        let unread = unread_in(&jira_dm(12, notice, "TWR-17"), None);
        assert_eq!(unread, expected.map(time));
    }

    #[rstest]
    #[case::unanswered(&[], true)]
    #[case::commented_before_it(&[(true, 11)], true)]
    #[case::someone_else_commented(&[(false, 13)], true)]
    #[case::commented_after_it(&[(true, 11), (false, 12), (true, 13)], false)]
    fn a_jira_mention_asks_until_the_user_comments_on_its_ticket(
        #[case] comments: &[(bool, i64)],
        #[case] asks: bool,
    ) {
        let comments = comments
            .iter()
            .map(|&(from_me, second)| message(from_me, second))
            .collect();
        let mut ticket = ticket(&tower_key(), "In Progress", StatusCategory::InProgress);
        if let Context::Ticket(ticket) = &mut ticket {
            ticket.discussion.comments = comments;
        }
        let contexts = [ticket, jira_dm(12, Some(JiraNotice::Mention), "TWR-17")];
        let thread = ticket_thread(&contexts, None, None, true);
        let mention = assert_some!(
            thread
                .contexts
                .iter()
                .find(|context| matches!(context.context, Context::Slack(_)))
        );
        let turn = if asks { Turn::New } else { Turn::Done };
        assert_eq!((mention.turn, mention.ask.is_some()), (turn, asks));
    }

    #[rstest]
    #[case::own_ticket_open(StatusCategory::InProgress, StatusCategory::Done, true)]
    #[case::own_ticket_done(StatusCategory::Done, StatusCategory::InProgress, false)]
    fn an_assignment_asks_until_its_own_ticket_is_done(
        #[case] own: StatusCategory,
        #[case] other: StatusCategory,
        #[case] asks: bool,
    ) {
        let other_key = assert_some!(TicketKey::parse("TWR-18"));
        // The thread is filed under TWR-17, but the message is about TWR-18
        let assigned = jira_dm(12, Some(JiraNotice::Assignment), "TWR-18");
        let contexts = [
            ticket(&tower_key(), "Building", other),
            ticket(&other_key, "Building", own),
            assigned.clone(),
        ];
        let build = |context_marks: &HashMap<String, ContextMark>| {
            let threads = build_threads(
                &Input {
                    contexts: &contexts,
                    marks: &HashMap::new(),
                    waits: &HashMap::new(),
                    context_marks,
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
            assert_some!(
                threads
                    .into_iter()
                    .flat_map(|thread| thread.contexts)
                    .find(|context| context.context == assigned)
            )
        };

        let context = build(&HashMap::new());
        let turn = if asks { Turn::New } else { Turn::Done };
        assert_eq!((context.turn, context.ask.is_some()), (turn, asks));

        // Start marked it as needing a reply while the ticket was open
        let started = mark(ContextStatus::NeedsReply, Turn::New, 13);
        let context = build(&HashMap::from([(assigned.key(), started)]));
        let turn = if asks { Turn::Mine } else { Turn::Done };
        assert_eq!((context.turn, context.manual.is_some()), (turn, asks));
    }

    #[rstest]
    #[case::reply_after_it(&[(false, true), (false, false)], Turn::New, Some(11))]
    #[case::reply_before_it(&[(false, false), (false, true)], Turn::New, Some(10))]
    #[case::own_reply_before_it(&[(true, false), (false, true)], Turn::Done, None)]
    fn people_still_ask_in_a_thread_with_a_jira_update(
        #[case] messages: &[(bool, bool)],
        #[case] expected: Turn,
        #[case] ask: Option<i64>,
    ) {
        let messages = (10..)
            .zip(messages)
            .map(|(second, &(from_me, update))| Message {
                notice: update.then_some(JiraNotice::Update),
                ..message(from_me, second)
            })
            .collect();
        let context = slack(ChannelKind::DirectMessage, "1.0", messages);
        let thread = marked_thread(&[context], &[]);
        assert_eq!(thread.contexts[0].turn, expected);
        assert_eq!(thread.contexts[0].ask, ask.map(time));
    }
}
