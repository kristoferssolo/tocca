use crate::domain::{
    Message, NoteId, PrRole, PrState, PullRequest, ReviewDecision, ThreadId, Ticket, TicketKey,
    Turn, is_zero,
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, fmt::Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChannelKind {
    Channel,
    DirectMessage,
    Group,
}

/// A Slack thread the user takes part in or was mentioned in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlackThread {
    pub channel_id: String,
    /// Display name, such as `proj-consents`, or the other person for a DM.
    pub channel_name: String,
    pub kind: ChannelKind,
    pub thread_ts: String,
    pub permalink: String,
    /// The most recent messages, oldest first, led by the thread's root
    /// message when it has replies.
    pub messages: Vec<Message>,
    /// The ticket named in the thread, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<TicketKey>,
    /// Messages dropped between the first message and the kept ones.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub skipped: usize,
    /// Latest direct mention from someone else among the skipped replies
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_mention_at: Option<Timestamp>,
}

/// Something the user wrote down, such as an office conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub id: NoteId,
    /// The thread the note is attached to; `None` makes it a thread of its own.
    pub thread: Option<ThreadId>,
    pub text: String,
    pub created_at: Timestamp,
}

/// One piece of a thread, as fetched from its source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Context {
    Ticket(Ticket),
    PullRequest(PullRequest),
    Slack(SlackThread),
    Note(Note),
}

impl Context {
    /// Stable key of the context, which the store keys its
    /// [`ContextMark`] by. The format must not change once data exists.
    #[must_use]
    pub fn key(&self) -> String {
        let cap = match self {
            Self::Ticket(ticket) => 7_usize.saturating_add(ticket.key.as_str().len()),
            Self::PullRequest(pr) => 12_usize.saturating_add(pr.repo.len()),
            Self::Slack(slack) => 7_usize
                .saturating_add(slack.channel_id.len())
                .saturating_add(slack.thread_ts.len()),
            Self::Note(note) => 5_usize.saturating_add(note.id.0.len()),
        };
        let mut out = String::with_capacity(cap);
        self.write_key(&mut out);
        out
    }

    /// Writes [`Self::key`] into `out` without allocating when `out` has capacity.
    pub fn write_key(&self, out: &mut String) {
        out.clear();
        let _ = match self {
            Self::Ticket(ticket) => write!(out, "ticket:{}", ticket.key),
            Self::PullRequest(pr) => write!(out, "pr:{}#{}", pr.repo, pr.number),
            Self::Slack(slack) => write!(out, "slack:{}/{}", slack.channel_id, slack.thread_ts),
            Self::Note(note) => write!(out, "note:{}", note.id.0),
        };
    }

    /// Whether `key` equals [`Self::key`], without allocating.
    #[must_use]
    pub fn has_key(&self, key: &str) -> bool {
        match self {
            Self::Ticket(ticket) => key.strip_prefix("ticket:") == Some(ticket.key.as_str()),
            Self::PullRequest(pr) => key
                .strip_prefix("pr:")
                .and_then(|rest| rest.strip_prefix(pr.repo.as_str()))
                .and_then(|rest| rest.strip_prefix('#'))
                .filter(|number| {
                    !number.is_empty()
                        && number.bytes().all(|byte| byte.is_ascii_digit())
                        && (number.len() == 1 || !number.starts_with('0'))
                })
                .and_then(|number| number.parse::<u64>().ok())
                .is_some_and(|number| number == pr.number),
            Self::Slack(slack) => {
                key.strip_prefix("slack:")
                    .and_then(|rest| rest.strip_prefix(slack.channel_id.as_str()))
                    .and_then(|rest| rest.strip_prefix('/'))
                    == Some(slack.thread_ts.as_str())
            }
            Self::Note(note) => key.strip_prefix("note:") == Some(note.id.0.as_str()),
        }
    }

    /// The user's question nobody has answered: the last word in a Slack
    /// thread or a ticket's comments, when the user wrote it and it ends in
    /// a question mark.
    #[must_use]
    pub fn open_question(&self) -> Option<&Message> {
        let messages = match self {
            Self::Ticket(ticket) => ticket.discussion.comments.as_slice(),
            Self::Slack(slack) => slack.messages.as_slice(),
            Self::PullRequest(_) | Self::Note(_) => return None,
        };
        messages
            .last()
            .filter(|message| message.from_me && message.text.trim_end().ends_with('?'))
    }
}

/// A context together with whose move it is in that context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadContext {
    pub context: Context,
    pub turn: Turn,
    /// The status the user set by hand, while it holds. `turn` follows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual: Option<ContextStatus>,
    /// When an ask the user has not taken up arrived: a new ticket, a review
    /// request, an unanswered Slack thread or direct message, or a direct
    /// mention after the user's last reply. Such a thread shows in Todo
    /// until it is in My work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<Timestamp>,
    /// How the user put the context in this work item by hand, if they did
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placed: Option<Placed>,
    /// When the user last read the context, while it is unread: someone else
    /// wrote in it since (apart from quieted channel replies), or the user
    /// marked it unread
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread: Option<Timestamp>,
}

impl ThreadContext {
    /// What the user waits for here, whatever the rest of the item says. A
    /// ticket that only follows its pull request waits for nothing itself.
    pub(super) fn awaits(&self) -> Option<AwaitedKind> {
        if self.turn != Turn::Theirs {
            return None;
        }
        match &self.context {
            Context::PullRequest(pr)
                if pr.role == PrRole::Author
                    && pr.state == PrState::Open
                    && pr.review == ReviewDecision::Pending =>
            {
                Some(AwaitedKind::Review)
            }
            Context::Slack(_) => Some(AwaitedKind::Reply),
            _ if self.manual == Some(ContextStatus::Waiting) => Some(AwaitedKind::Reply),
            _ => None,
        }
    }
}

/// What someone else owes the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AwaitedKind {
    /// A review of the user's own pull request
    Review,
    /// An answer to the user, or anything else they put in Waiting by hand
    Reply,
    /// Another next step, such as testing a ticket or reworking a pull
    /// request the user reviewed
    Move,
}

/// Something a thread waits on someone else for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Awaited<'a> {
    pub kind: AwaitedKind,
    /// Where it is awaited; `None` when only the item as a whole waits.
    pub context: Option<&'a Context>,
}

/// How a context came to be where it is, when the user placed it by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Placed {
    /// The user moved it here from where tocca grouped it.
    Moved,
    /// The user added the ticket here by its key.
    Added,
}

/// Whose move a conversation is, as the user set it by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ContextStatus {
    NeedsReply,
    Waiting,
    Done,
}

impl ContextStatus {
    #[must_use]
    pub const fn turn(self) -> Turn {
        match self {
            Self::NeedsReply => Turn::Mine,
            Self::Waiting => Turn::Theirs,
            Self::Done => Turn::Done,
        }
    }
}

/// A manual status and the derived turn it replaced
///
/// The status lapses when someone else writes or the derived turn changes.
/// In Slack channels, [`ContextStatus::Done`] lasts until someone directly
/// mentions the user after `at`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ContextMark {
    pub status: ContextStatus,
    /// The derived turn when the status was set
    pub auto: Turn,
    pub at: Timestamp,
}

/// Where the user put a context by hand, overriding automatic grouping. It
/// is keyed by [`Context::key`]; a ticket's placement carries the ticket's
/// whole work item along.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placement {
    /// The work item the context joins; `None` gives it an item of its own.
    pub target: Option<ThreadId>,
    /// When the user added the ticket by hand, which makes Jira sync fetch
    /// it; `None` for a context that was only moved.
    pub added_at: Option<Timestamp>,
}

/// When the user last read a context, keyed by [`Context::key`]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReadMark {
    pub read_at: Timestamp,
    /// The user marked it unread by hand; it stays unread until read again.
    pub unread: bool,
}

/// What the user has read
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadState {
    /// Activity before this counts as read: the first launch that kept read
    /// state, or the last time the user marked everything read
    pub since: Timestamp,
    /// By [`Context::key`]
    pub contexts: HashMap<String, ReadMark>,
}
