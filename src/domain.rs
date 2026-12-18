//! Types shared by the sources, the engine, the store, and the UI.
//!
//! A [`Thread`] gathers everything about one piece of work: a Jira ticket with
//! the pull requests and Slack threads linked to it, or a pull request with
//! its Slack discussions. Slack questions and notes can also form standalone
//! threads. Each context says whose [`Turn`] it is, and the engine derives
//! the thread's [`ThreadState`] from those turns and the user's [`Mark`], if any.
//!
//! Every type here crosses the client/server boundary in server functions, so
//! all of them are serializable.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::{
    borrow::Borrow,
    collections::HashMap,
    fmt::{self, Write},
    ops::Not,
};

/// Jira issue key, such as `OPS-4712`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TicketKey(String);

impl TicketKey {
    /// Parses a whole key: an uppercase project prefix, a dash, and a number.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (project, number) = text.split_once('-')?;
        let mut project_chars = project.chars();
        let starts_with_letter = project_chars.next().is_some_and(|c| c.is_ascii_uppercase());
        let project_is_valid = starts_with_letter
            && project_chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
        let number_is_valid = !number.is_empty() && number.chars().all(|c| c.is_ascii_digit());
        (project_is_valid && number_is_valid).then(|| Self(text.to_owned()))
    }

    /// Finds the first key of one of `projects` in free text, ignoring case,
    /// so that branch names such as `feature/ops-4712-login-redirect` match.
    ///
    /// Only the given project prefixes count, because text like `utf-8` has
    /// the same shape as a key.
    #[must_use]
    pub fn find_in(text: &str, projects: &[&str]) -> Option<Self> {
        if projects.is_empty() || !text.contains('-') {
            return None;
        }
        for word in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-') {
            if !word.contains('-') {
                continue;
            }
            let mut parts = word.split('-');
            let Some(mut prev) = parts.next() else {
                continue;
            };
            for number in parts {
                if !number.is_empty()
                    && number.bytes().all(|byte| byte.is_ascii_digit())
                    && let Some(project) = projects
                        .iter()
                        .find(|candidate| candidate.eq_ignore_ascii_case(prev))
                {
                    let mut chars = project.bytes();
                    let valid_project = chars.next().is_some_and(|byte| byte.is_ascii_alphabetic())
                        && chars.all(|byte| byte.is_ascii_alphanumeric());
                    if valid_project {
                        let mut key = String::with_capacity(
                            project.len().saturating_add(1).saturating_add(number.len()),
                        );
                        for byte in project.bytes() {
                            key.push(char::from(byte.to_ascii_uppercase()));
                        }
                        key.push('-');
                        key.push_str(number);
                        return Some(Self(key));
                    }
                }
                prev = number;
            }
        }
        None
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TicketKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Stable identifier of a thread. The store keys marks and notes by it, so the
/// format of each constructor must not change once data exists.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ThreadId(String);

impl ThreadId {
    /// The thread of a Jira ticket and everything that mentions its key.
    #[must_use]
    pub fn for_ticket(key: &TicketKey) -> Self {
        Self(format!("ticket:{key}"))
    }

    /// The thread of a pull request that mentions no ticket.
    #[must_use]
    pub fn for_pull_request(repo: &str, number: u64) -> Self {
        Self(format!("pr:{repo}#{number}"))
    }

    /// The thread of a Slack conversation without a linked ticket or pull request.
    #[must_use]
    pub fn for_slack_thread(channel_id: &str, thread_ts: &str) -> Self {
        Self(format!("slack:{channel_id}/{thread_ts}"))
    }

    /// The thread of a note that is not attached to any other thread.
    #[must_use]
    pub fn for_note(note: &NoteId) -> Self {
        Self(format!("note:{}", note.0))
    }

    /// Rebuilds an id read back from storage.
    #[must_use]
    pub const fn from_stored(id: String) -> Self {
        Self(id)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for ThreadId {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ThreadId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Identifier of a hand-written note.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct NoteId(pub String);

/// Whose move it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Turn {
    /// The user owes something: a reply, a review, a fix, or a status change.
    Mine,
    /// An ask the user has not taken up yet: a ticket not started, a Slack
    /// thread they have not answered, or a review request.
    New,
    /// Someone else owes the next move.
    Theirs,
    /// Nothing is left to do.
    Done,
}

/// Someone on the other end of a context, as the source names them.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Person {
    /// Source-specific id: a GitHub login, Jira account id, or Slack user id.
    pub id: String,
    pub name: String,
}

/// One message in a Slack thread, a review comment on a pull request, or a
/// comment on a Jira ticket. `text` is Slack mrkdwn; see [`crate::mrkdwn`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub author: Person,
    pub from_me: bool,
    pub text: String,
    pub at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Someone else mentioned the user by name in it, as the source marks
    /// mentions. Mentions of a group, `@here`, or `@channel` do not count.
    #[serde(default, skip_serializing_if = "Not::not")]
    pub mentions_me: bool,
    /// What it reports, when it is a direct message from Jira's Slack app
    /// that tocca recognizes
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<JiraNotice>,
}

impl Message {
    /// Whether it only reports a change, so on its own it never asks, makes
    /// its context unread, reopens a settled item, or ends a wait.
    #[must_use]
    pub fn is_informational(&self) -> bool {
        self.notice == Some(JiraNotice::Update)
    }
}

/// What a direct message from Jira's Slack app reports about a ticket.
/// Wording tocca does not know is not a notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum JiraNotice {
    /// The status, description, or attachments changed, or someone commented
    /// without mentioning the user. The ticket itself shows the comment.
    Update,
    /// The ticket was assigned or created, which asks until it is done
    Assignment,
    /// A comment mentions the user, which asks until they comment on the
    /// ticket after it or the ticket is done
    Mention,
}

/// Jira's status category, which stays stable when status names change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StatusCategory {
    ToDo,
    InProgress,
    Done,
}

/// A Jira issue assigned to the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub key: TicketKey,
    pub summary: String,
    /// Status name as Jira shows it, such as `In review`.
    pub status: String,
    pub category: StatusCategory,
    pub url: String,
    pub updated_at: Timestamp,
    #[serde(default, skip_serializing_if = "Discussion::is_empty")]
    pub discussion: Discussion,
    /// Parent, children, and links to other tickets. Cached tickets from
    /// before relations were read have none.
    #[serde(default, skip_serializing_if = "Relations::is_empty")]
    pub relations: Relations,
    /// Assigned to someone else or to no one, which only a ticket the user
    /// added by hand can be. It asks nothing of the user unless a comment
    /// mentions them.
    #[serde(default, skip_serializing_if = "Not::not")]
    pub not_mine: bool,
    /// Why Jira did not return a ticket the user added, such as a key that
    /// does not exist or that the account may not see. The other fields are
    /// then placeholders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

impl Ticket {
    /// Whether Start moves this ticket to the start status in Jira: the
    /// user's own ticket that is still to do. A ticket added by hand that is
    /// assigned to someone else stays where it is.
    #[must_use]
    pub fn moves_on_start(&self) -> bool {
        self.category == StatusCategory::ToDo && !self.not_mine
    }

    /// Links in which another ticket blocks this one and is not done yet.
    pub fn unresolved_blockers(&self) -> impl Iterator<Item = &TicketLink> {
        self.relations
            .links
            .iter()
            .filter(|link| link.blocks_this() && link.other.category != Some(StatusCategory::Done))
    }
}

/// A ticket's place among other tickets, as its last sync saw them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relations {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<RelatedTicket>,
    /// Its sub-tasks
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<RelatedTicket>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<TicketLink>,
}

impl Relations {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.parent.is_none() && self.children.is_empty() && self.links.is_empty()
    }
}

/// Another ticket, which need not be assigned to the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelatedTicket {
    pub key: TicketKey,
    /// Empty when Jira left it out
    pub summary: String,
    /// Status name as Jira shows it; empty when Jira left it out
    pub status: String,
    /// `None` when Jira left the category out or sent one tocca does not know
    pub category: Option<StatusCategory>,
    pub url: String,
}

/// A Jira issue link between a ticket and `other`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketLink {
    /// Jira's id for the link, which removing it needs
    pub id: String,
    pub kind: LinkType,
    pub direction: LinkDirection,
    pub other: RelatedTicket,
}

impl TicketLink {
    /// How the ticket relates to `other`, in Jira's wording, such as
    /// `is blocked by`.
    #[must_use]
    pub fn label(&self) -> &str {
        let wording = match self.direction {
            LinkDirection::Inward => &self.kind.inward,
            LinkDirection::Outward => &self.kind.outward,
        };
        if wording.trim().is_empty() {
            &self.kind.name
        } else {
            wording
        }
    }

    /// Whether `other` blocks the ticket: the inward side of a blocking link.
    #[must_use]
    pub fn blocks_this(&self) -> bool {
        self.direction == LinkDirection::Inward && self.kind.is_blocking()
    }
}

/// A kind of issue link, with its wording for each side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkType {
    /// Such as `Blocks`
    pub name: String,
    /// How the inward side reads, such as `is blocked by`
    pub inward: String,
    /// How the outward side reads, such as `blocks`
    pub outward: String,
}

impl LinkType {
    /// Whether this is Jira's blocking link type. Its name is `Blocks` on a
    /// standard site; a renamed one is still recognized by its inward wording.
    #[must_use]
    pub fn is_blocking(&self) -> bool {
        self.name.eq_ignore_ascii_case("blocks")
            || self
                .inward
                .as_bytes()
                .windows(10)
                .any(|window| window.eq_ignore_ascii_case(b"blocked by"))
    }
}

/// Which side of a link a ticket is on. On the inward side the ticket reads
/// as the link type's `inward` wording toward the other ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkDirection {
    Inward,
    Outward,
}

/// A relation the user adds from a ticket to another one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NewRelation {
    /// An issue link of the type named `link_type`, with the ticket on the
    /// `direction` side: on the inward side of `Blocks`, the other ticket
    /// blocks it.
    Link {
        link_type: String,
        direction: LinkDirection,
    },
    /// The other ticket becomes the ticket's parent.
    ChildOf,
    /// The ticket becomes the other ticket's parent.
    ParentOf,
}

/// A ticket's description and latest comments, in Slack mrkdwn so the thread
/// panel shows them like messages.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discussion {
    /// Empty when the ticket has none
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// The latest comments, oldest first
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<Message>,
    /// Older comments left out of `comments`
    #[serde(default, skip_serializing_if = "is_zero")]
    pub earlier: usize,
    /// The ticket's files that the description and comments show, which
    /// their text refers to as `<attachment:ID|name>`
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
}

impl Discussion {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.description.is_empty()
            && self.comments.is_empty()
            && self.earlier == 0
            && self.attachments.is_empty()
    }
}

/// A file attached to a Jira ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// Jira's attachment id, a decimal number
    pub id: String,
    pub filename: String,
    /// The media type Jira detected, such as `image/png`
    pub mime_type: String,
    /// Size in bytes
    pub size: u64,
    /// Where a browser signed in to Jira opens the file
    pub url: String,
}

impl Attachment {
    /// Largest image shown in place; a bigger one is listed like a file.
    pub const INLINE_LIMIT: u64 = 10 * 1024 * 1024;

    /// Image types the webview shows. Others, such as TIFF or PSD, are
    /// listed like any file.
    const INLINE_TYPES: [&str; 6] = [
        "image/png",
        "image/jpeg",
        "image/gif",
        "image/webp",
        "image/bmp",
        "image/svg+xml",
    ];

    /// Whether the panel shows the file as an image in place
    #[must_use]
    pub fn shows_inline(&self) -> bool {
        self.size <= Self::INLINE_LIMIT && Self::INLINE_TYPES.contains(&self.mime_type.as_str())
    }

    /// The size for people, such as `163 KB`
    #[must_use]
    pub fn size_label(&self) -> String {
        const KB: u64 = 1024;
        const MB: u64 = KB * KB;
        match self.size {
            bytes if bytes < KB => format!("{bytes} B"),
            bytes if bytes < MB => format!("{} KB", bytes.div_ceil(KB)),
            bytes => {
                let tenths = bytes.saturating_mul(10).div_ceil(MB);
                format!("{}.{} MB", tenths / 10, tenths % 10)
            }
        }
    }
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_zero(value: &usize) -> bool {
    *value == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PrState {
    Draft,
    Open,
    Merged,
    Closed,
}

/// Combined state of a pull request's status checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Checks {
    None,
    Pending,
    Passing,
    Failing,
}

/// The latest review decision on a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReviewDecision {
    Pending,
    ChangesRequested,
    Approved,
}

/// Whether a merged pull request's code has reached staging.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Staging {
    /// Not tracked: the PR is open or closed, someone else wrote it, it does
    /// not target the default branch, or no staging workflow applies.
    #[default]
    Untracked,
    /// Merged, but no successful staging run has started since the merge.
    Pending,
    /// A successful staging run started at or after the merge.
    Deployed,
}

/// How the user relates to a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PrRole {
    Author,
    /// `requested` is false once the user has reviewed and no new review was
    /// requested since.
    Reviewer {
        requested: bool,
    },
}

/// A pull request the user wrote or was asked to review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    /// `owner/name`, such as `acme/api`.
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    /// The description in Slack mrkdwn, so it renders like messages. Empty
    /// when the pull request has none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub author: Person,
    pub role: PrRole,
    pub state: PrState,
    pub checks: Checks,
    pub review: ReviewDecision,
    /// Review comments and threads that still wait on the user's reply.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unanswered: Vec<Message>,
    /// When someone else last submitted a review of the user's own pull
    /// request, with or without comments. `None` for others' pull requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<Timestamp>,
    /// The user approved this pull request of someone else's, and the approval
    /// was not dismissed.
    #[serde(default)]
    pub approved_by_me: bool,
    /// The ticket named in the branch or title, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<TicketKey>,
    pub updated_at: Timestamp,
    #[serde(default)]
    pub merged_at: Option<Timestamp>,
    /// The branch the pull request merges from. Empty in snapshots saved
    /// before branch names were kept.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub head_branch: String,
    /// The branch the pull request merges into. Empty in snapshots saved
    /// before branch names were kept.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_branch: String,
    #[serde(default)]
    pub staging: Staging,
}

impl PullRequest {
    /// Whether the user still has to review this open or draft pull request:
    /// they have not approved it, or were asked to review it again since.
    #[must_use]
    pub const fn awaits_my_review(&self) -> bool {
        matches!(self.state, PrState::Open | PrState::Draft)
            && match self.role {
                PrRole::Author => false,
                PrRole::Reviewer { requested } => requested || !self.approved_by_me,
            }
    }
}

/// Reads the repository and number from a GitHub pull request URL, including
/// links to subpages, queries, or fragments.
pub(crate) fn pull_request_url(url: &str) -> Option<(&str, u64)> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    let path = rest.strip_prefix("github.com/")?.split(['?', '#']).next()?;
    let (repo_end, _) = path.match_indices('/').nth(1)?;
    let (repo, rest) = path.split_at_checked(repo_end)?;
    let (owner, name) = repo.split_once('/')?;
    let number = rest.strip_prefix("/pull/")?.split('/').next()?;
    if owner.is_empty() || name.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((repo, number.parse().ok()?))
}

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
        let mut out = String::new();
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
            .iter()
            .rfind(|message| !message.is_informational())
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
    fn awaits(&self) -> Option<AwaitedKind> {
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

/// The Jira link type a ticket the user adds is linked with, when they ask
pub const RELATES: &str = "Relates";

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

/// A one-click fix the app offers for a thread.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Action {
    /// Move a ticket whose status fell behind its pull request.
    TransitionTicket { key: TicketKey, to_status: String },
    /// Post a pull request to the review channel.
    ShareForReview { repo: String, number: u64 },
    /// Post a stack of pull requests to the review channel in one message,
    /// listed bottom first in the order to review them.
    ShareStack { repo: String, numbers: Vec<u64> },
}

/// A state the user set by hand. It outranks the derived state until it
/// expires or the thread changes.
///
/// [`Mark::Settled`] keeps existing Slack channel conversations quiet
/// until someone directly mentions the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Mark {
    Snoozed { until: Timestamp },
    Settled { at: Timestamp },
}

/// A work item the user put in Waiting by hand, keyed by [`ThreadId`].
///
/// It holds whatever the item's contexts say, until someone else writes or
/// reviews there after `at`, something not in `baseline` asks the user, or
/// the item finishes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wait {
    pub at: Timestamp,
    /// When to bring the item back to My work if the wait still holds.
    /// `None` waits without a deadline.
    pub remind_at: Option<Timestamp>,
    /// What already asked the user when the wait was set, as
    /// [`crate::engine::wait_signals`] lists it
    pub baseline: Vec<String>,
}

/// A [`Wait`] that still holds, as a [`Thread`] carries it
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Waiting {
    pub at: Timestamp,
    pub remind_at: Option<Timestamp>,
}

/// Where a thread shows up in the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ThreadState {
    /// At least one context is the user's move.
    Inbox,
    /// Nothing is in motion, but an ask the user has not taken up waits.
    Todo,
    /// Every open context waits on someone else, or the user put the thread
    /// in Waiting by hand and its reminder is not due.
    Waiting,
    Snoozed {
        until: Timestamp,
    },
    Settled {
        at: Timestamp,
    },
}

/// Everything about one piece of work, ready for the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: ThreadId,
    pub title: String,
    /// Repository or channel shown above the title, such as `api`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub contexts: Vec<ThreadContext>,
    pub state: ThreadState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<Action>,
    /// Actions the sync service applies on its own. They are not offered to
    /// the user and do not make the thread the user's move.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automatic: Vec<Action>,
    /// The wait the user set by hand, while it holds. The thread is
    /// [`ThreadState::Waiting`] until its reminder is due, then
    /// [`ThreadState::Inbox`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<Waiting>,
    /// When the user asked a question nobody has answered yet, while
    /// nothing but the item's own ongoing work keeps it in the inbox. The UI
    /// suggests Waiting for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<Timestamp>,
    pub updated_at: Timestamp,
}

impl Thread {
    /// The ticket the work item is named after, or else its first ticket
    #[must_use]
    pub fn ticket_key(&self) -> Option<TicketKey> {
        self.id
            .as_str()
            .strip_prefix("ticket:")
            .and_then(TicketKey::parse)
            .or_else(|| {
                self.contexts.iter().find_map(|entry| match &entry.context {
                    Context::Ticket(ticket) => Some(ticket.key.clone()),
                    _ => None,
                })
            })
    }

    /// Everything the thread waits on someone else for: reviews of the user's
    /// pull requests, conversations and items the user put in Waiting, and a
    /// question nobody has answered. When none of those explains why the
    /// thread is in Waiting, it is each context that is someone else's move,
    /// or else the thread as a whole, so a thread in Waiting always waits for
    /// something.
    ///
    /// A pull request the user has yet to share for review is their own move,
    /// and a settled thread waits for nothing.
    #[must_use]
    pub fn awaited(&self) -> Vec<Awaited<'_>> {
        if matches!(self.state, ThreadState::Settled { .. }) {
            return Vec::new();
        }
        let mut found = self
            .contexts
            .iter()
            .filter(|entry| !self.offers_share(&entry.context))
            .filter_map(|entry| {
                Some(Awaited {
                    kind: entry.awaits()?,
                    context: Some(&entry.context),
                })
            })
            .collect::<Vec<_>>();
        if self.waiting.is_some() || self.asked.is_some() {
            let context = self
                .contexts
                .iter()
                .filter_map(|entry| Some((entry.context.open_question()?.at, &entry.context)))
                .max_by_key(|(at, _)| *at)
                .map(|(_, context)| context);
            let listed = found.iter().any(|awaited| match context {
                Some(_) => awaited.context == context,
                None => awaited.kind == AwaitedKind::Reply,
            });
            if !listed {
                found.push(Awaited {
                    kind: AwaitedKind::Reply,
                    context,
                });
            }
        }
        if found.is_empty() && self.state == ThreadState::Waiting {
            found.extend(
                self.contexts
                    .iter()
                    .filter(|entry| entry.turn == Turn::Theirs)
                    .map(|entry| Awaited {
                        kind: AwaitedKind::Move,
                        context: Some(&entry.context),
                    }),
            );
            if found.is_empty() {
                found.push(Awaited {
                    kind: AwaitedKind::Move,
                    context: None,
                });
            }
        }
        found
    }

    /// Whether an action offers to share `context` for review.
    #[must_use]
    pub fn offers_share(&self, context: &Context) -> bool {
        let Context::PullRequest(pr) = context else {
            return false;
        };
        self.actions.iter().any(|action| match action {
            Action::ShareForReview { repo, number } => *repo == pr.repo && *number == pr.number,
            Action::ShareStack { repo, numbers } => {
                *repo == pr.repo && numbers.contains(&pr.number)
            }
            Action::TransitionTicket { .. } => false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_none, assert_some_eq};
    use rstest::rstest;

    fn attachment(mime_type: &str, size: u64) -> Attachment {
        Attachment {
            id: "10001".to_owned(),
            filename: "file".to_owned(),
            mime_type: mime_type.to_owned(),
            size,
            url: String::new(),
        }
    }

    #[rstest]
    #[case::bytes(512, "512 B")]
    #[case::kilobytes_round_up(166_533, "163 KB")]
    #[case::megabytes_to_a_tenth(1_572_864, "1.5 MB")]
    fn attachment_sizes_read_for_people(#[case] size: u64, #[case] expected: &str) {
        assert_eq!(attachment("text/plain", size).size_label(), expected);
    }

    #[rstest]
    #[case::png("image/png", 166_533, true)]
    #[case::too_large("image/png", Attachment::INLINE_LIMIT + 1, false)]
    #[case::image_the_webview_cannot_show("image/tiff", 1024, false)]
    fn only_shown_image_types_within_the_limit_show_in_place(
        #[case] mime_type: &str,
        #[case] size: u64,
        #[case] expected: bool,
    ) {
        assert_eq!(attachment(mime_type, size).shows_inline(), expected);
    }

    #[rstest]
    #[case::plain("OPS-4712")]
    #[case::digit_in_project("SE2-1")]
    fn ticket_key_parses_whole_keys(#[case] text: &str) {
        assert_some_eq!(
            TicketKey::parse(text).map(|key| key.to_string()),
            text.to_owned()
        );
    }

    #[rstest]
    #[case::lowercase("ops-4712")]
    #[case::missing_number("OPS-")]
    #[case::missing_project("-4712")]
    #[case::letter_in_number("OPS-47a")]
    #[case::digit_first("2OPS-1")]
    #[case::missing_dash("OPS4712")]
    fn ticket_key_rejects_malformed_keys(#[case] text: &str) {
        assert_none!(TicketKey::parse(text));
    }

    #[rstest]
    #[case::branch_name("feature/ops-4712-login-redirect", "OPS-4712")]
    #[case::pr_title("OPS-4491: Fix the login redirect", "OPS-4491")]
    #[case::first_of_several("first ops-1 then OPS-2", "OPS-1")]
    fn ticket_key_is_found_in_text(#[case] text: &str, #[case] expected: &str) {
        assert_some_eq!(
            TicketKey::find_in(text, &["OPS"]).map(|key| key.to_string()),
            expected.to_owned()
        );
    }

    #[rstest]
    #[case::same_shape_as_a_key("build/utf-8 fix")]
    #[case::other_project("ABC-123 is another project")]
    #[case::no_number_or_no_dash("sef-abc and sef 12")]
    fn ticket_key_is_not_found_in_text(#[case] text: &str) {
        assert_none!(TicketKey::find_in(text, &["OPS"]));
    }

    fn link(
        name: &str,
        inward: &str,
        direction: LinkDirection,
        category: Option<StatusCategory>,
    ) -> TicketLink {
        TicketLink {
            id: "20001".to_owned(),
            kind: LinkType {
                name: name.to_owned(),
                inward: inward.to_owned(),
                outward: "blocks".to_owned(),
            },
            direction,
            other: RelatedTicket {
                key: TicketKey::parse("OPS-7").unwrap(),
                summary: String::new(),
                status: String::new(),
                category,
                url: "https://example.test/browse/OPS-7".to_owned(),
            },
        }
    }

    #[rstest]
    #[case::open_blocker(
        "Blocks",
        "is blocked by",
        LinkDirection::Inward,
        Some(StatusCategory::InProgress),
        true
    )]
    #[case::done_blocker(
        "Blocks",
        "is blocked by",
        LinkDirection::Inward,
        Some(StatusCategory::Done),
        false
    )]
    #[case::unknown_status("Blocks", "is blocked by", LinkDirection::Inward, None, true)]
    #[case::renamed_type(
        "Hindernis",
        "is blocked by",
        LinkDirection::Inward,
        Some(StatusCategory::ToDo),
        true
    )]
    #[case::blocks_another(
        "Blocks",
        "is blocked by",
        LinkDirection::Outward,
        Some(StatusCategory::ToDo),
        false
    )]
    #[case::other_type(
        "Relates",
        "relates to",
        LinkDirection::Inward,
        Some(StatusCategory::ToDo),
        false
    )]
    fn only_open_tickets_blocking_this_one_are_unresolved_blockers(
        #[case] name: &str,
        #[case] inward: &str,
        #[case] direction: LinkDirection,
        #[case] category: Option<StatusCategory>,
        #[case] blocked: bool,
    ) {
        let ticket = Ticket {
            key: TicketKey::parse("DEMO-42").unwrap(),
            summary: "Export invoices".to_owned(),
            status: "In Progress".to_owned(),
            category: StatusCategory::InProgress,
            url: "https://example.test/browse/DEMO-42".to_owned(),
            updated_at: "2026-12-01T12:00:00Z".parse().unwrap(),
            discussion: Discussion::default(),
            relations: Relations {
                links: vec![link(name, inward, direction, category)],
                ..Relations::default()
            },
            not_mine: false,
            unavailable: None,
        };
        assert_eq!(ticket.unresolved_blockers().count() == 1, blocked);
    }

    #[test]
    fn tickets_cached_before_relations_load_without_them() {
        let cached = r#"{
            "key": "DEMO-42",
            "summary": "Export invoices",
            "status": "In Progress",
            "category": "InProgress",
            "url": "https://example.test/browse/DEMO-42",
            "updated_at": "2026-12-01T12:00:00Z",
            "discussion": { "description": "", "comments": [], "earlier": 0 }
        }"#;
        let ticket: Ticket = serde_json::from_str(cached).unwrap();
        assert_eq!(ticket.relations, Relations::default());
    }
}
