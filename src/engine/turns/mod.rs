use crate::{
    domain::{
        ChannelKind, Checks, Context, ContextMark, ContextStatus, Mark, Message, Placed, Placement,
        PrRole, PrState, PullRequest, ReadMark, ReviewDecision, SlackThread, StatusCategory,
        ThreadContext, ThreadId, Turn,
    },
    engine::workflow::TicketStep,
};
use jiff::Timestamp;

#[cfg(test)]
mod tests;

pub(super) fn context_turn(
    context: &Context,
    id: &ThreadId,
    has_open_pr: bool,
    step: &TicketStep,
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
        Context::Slack(slack) => slack_turn(slack),
        Context::Note(note) if id.as_str().strip_prefix("note:") == Some(note.id.0.as_str()) => {
            Turn::Mine
        }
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

/// The derived turn of a Slack conversation. Having the last word is not
/// waiting on anyone; a reply makes it the user's move, unless it asks the
/// user directly.
#[must_use]
pub fn slack_turn(slack: &SlackThread) -> Turn {
    match slack.messages.last() {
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
            .then(|| slack.messages.last().map(|message| message.at))
            .flatten(),
        Context::Note(_) => None,
    }
}

/// The latest message someone else wrote in `context`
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
pub(super) struct MessageActivity {
    pub(super) incoming: Option<Timestamp>,
    pub(super) outgoing: Option<Timestamp>,
    /// Includes reviews without comments, which do not change the turn
    pub(super) others: Option<Timestamp>,
}

impl MessageActivity {
    pub(super) fn of(context: &Context) -> Self {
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
pub(super) fn unread_since(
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
        || slack
            .messages
            .iter()
            .any(|message| message.mentions_me && !message.from_me && message.at > at)
}

/// Only explicit dismissals silence a channel. Slack retains the root even
/// when it trims replies, so a new conversation on the same ticket stays active.
pub(super) fn quiet_channel_since(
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

pub(super) fn holds_at(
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

pub(super) fn with_mark(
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
