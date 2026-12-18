//! What the outline shows for a thread, kept apart from the components so it
//! can be tested without rendering.

use crate::{
    api::SourceStatus,
    domain::{
        Action, ChannelKind, Checks, Context, ContextStatus, LinkDirection, LinkType, Message,
        NewRelation, PrRole, PrState, PullRequest, RELATES, RelatedTicket, Relations,
        ReviewDecision, SlackThread, StatusCategory, Thread, ThreadContext, ThreadId, ThreadState,
        Ticket, TicketKey, Turn, pull_request_url,
    },
    engine,
    mrkdwn::{self, Block, Span},
    ui::{snooze::presets, time},
};
use jiff::{SignedDuration, Timestamp, tz::TimeZone};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::HashMap,
    fmt::Write,
    mem::{Discriminant, discriminant},
    sync::Arc,
};

/// The kinds of context a work item row shows one icon for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextIcon {
    Ticket,
    /// The user's own pull request, in a state other than merged
    PullRequest(PrState),
    /// Someone else's pull request, in a state other than merged
    Review(PrState),
    Merged,
    Slack,
    Note,
}

impl ContextIcon {
    #[must_use]
    pub const fn for_context(context: &Context) -> Self {
        match context {
            Context::Ticket(_) => Self::Ticket,
            Context::PullRequest(pr) => match (pr.state, pr.role) {
                (PrState::Merged, _) => Self::Merged,
                (state, PrRole::Reviewer { .. }) => Self::Review(state),
                (state, PrRole::Author) => Self::PullRequest(state),
            },
            Context::Slack(_) => Self::Slack,
            Context::Note(_) => Self::Note,
        }
    }

    /// The theme color name behind [`Self::app_class`], such as `slack`.
    #[must_use]
    pub const fn tint(self) -> &'static str {
        match self {
            Self::Ticket => "jira",
            Self::PullRequest(state) | Self::Review(state) => match state {
                PrState::Draft => "pr-draft",
                PrState::Open => "pr-open",
                PrState::Merged => "pr-merged",
                PrState::Closed => "pr-closed",
            },
            Self::Merged => "pr-merged",
            Self::Slack => "slack",
            Self::Note => "note",
        }
    }

    /// The text color of the app the context comes from, so rows show their
    /// sources at a glance. Pull requests take GitHub's color for their
    /// state instead: draft, open, merged, or closed.
    #[must_use]
    pub const fn app_class(self) -> &'static str {
        match self {
            Self::Ticket => "text-jira",
            Self::PullRequest(state) | Self::Review(state) => match state {
                PrState::Draft => "text-pr-draft",
                PrState::Open => "text-pr-open",
                PrState::Merged => "text-pr-merged",
                PrState::Closed => "text-pr-closed",
            },
            Self::Merged => "text-pr-merged",
            Self::Slack => "text-slack",
            Self::Note => "text-note",
        }
    }
}

/// One source icon on a collapsed work item row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowIcon {
    pub icon: ContextIcon,
    /// Some context of this kind is the user's move.
    pub mine: bool,
    pub label: String,
}

/// One icon per kind of context, in thread order. Several pull requests share
/// one icon, which is lit when any of them is the user's move.
#[must_use]
pub fn row_icons(thread: &Thread) -> Vec<RowIcon> {
    let mut kinds: [Option<Discriminant<Context>>; 4] = [None; 4];
    let mut icons: Vec<RowIcon> = Vec::with_capacity(thread.contexts.len().min(4));
    for thread_context in &thread.contexts {
        let mine = thread_context.turn == Turn::Mine;
        let kind = discriminant(&thread_context.context);
        let existing = kinds
            .iter()
            .take(icons.len())
            .position(|seen| *seen == Some(kind));
        match existing.and_then(|index| icons.get_mut(index)) {
            Some(icon) if mine && !icon.mine => *icon = row_icon(thread_context, mine),
            Some(_) => {}
            None => {
                if let Some(slot) = kinds.get_mut(icons.len()) {
                    *slot = Some(kind);
                }
                icons.push(row_icon(thread_context, mine));
            }
        }
    }
    icons
}

fn row_icon(context: &ThreadContext, mine: bool) -> RowIcon {
    RowIcon {
        icon: ContextIcon::for_context(&context.context),
        mine,
        label: context_status(context),
    }
}

/// A context's status: the one the user set, else [`status`].
#[must_use]
pub fn context_status(context: &ThreadContext) -> String {
    context.manual.map_or_else(
        || status(&context.context),
        |manual| status_label(manual).to_owned(),
    )
}

#[must_use]
pub const fn status_label(status: ContextStatus) -> &'static str {
    match status {
        ContextStatus::NeedsReply => "Needs reply",
        ContextStatus::Waiting => "Waiting",
        ContextStatus::Done => "Done",
    }
}

/// What the quick Done button beside a context's status does, from the
/// status the user set and whether the context is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickDone {
    /// Sets the status to Done by hand
    Mark,
    /// Hands a Done the user set back to tocca
    Unmark,
    /// tocca already derives Done, so a click has nothing to set
    AutoDone,
}

impl QuickDone {
    #[must_use]
    pub const fn new(manual: Option<ContextStatus>, done: bool) -> Self {
        match manual {
            Some(ContextStatus::Done) => Self::Unmark,
            None if done => Self::AutoDone,
            _ => Self::Mark,
        }
    }

    /// The context is done, so the button shows as active.
    #[must_use]
    pub const fn active(self) -> bool {
        !matches!(self, Self::Mark)
    }

    /// A click changes the status; not when tocca already derives Done.
    #[must_use]
    pub const fn clickable(self) -> bool {
        !matches!(self, Self::AutoDone)
    }

    /// What a click passes to `set_status`: Done, or `None` to hand the
    /// status back to tocca.
    #[must_use]
    pub const fn sets(self) -> Option<ContextStatus> {
        match self {
            Self::Mark => Some(ContextStatus::Done),
            Self::Unmark | Self::AutoDone => None,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mark => "Mark done",
            Self::Unmark => "Back to auto",
            Self::AutoDone => "Done automatically",
        }
    }
}

/// The muted status beside a context's name.
#[must_use]
pub fn status(context: &Context) -> String {
    match context {
        Context::Ticket(ticket) => ticket.status.clone(),
        Context::PullRequest(pr) => pull_request_status(pr),
        Context::Slack(slack) => match slack.kind {
            ChannelKind::DirectMessage => "Direct message".to_owned(),
            ChannelKind::Group => "Group".to_owned(),
            ChannelKind::Channel => match unanswered(slack).len() {
                0 => "Answered".to_owned(),
                1 => "1 unanswered".to_owned(),
                count => format!("{count} unanswered"),
            },
        },
        Context::Note(_) => "Note".to_owned(),
    }
}

fn pull_request_status(pr: &PullRequest) -> String {
    let state = match pr.state {
        PrState::Draft => "Draft",
        PrState::Open => "Open",
        PrState::Merged => return "Merged".to_owned(),
        PrState::Closed => return "Closed".to_owned(),
    };
    let detail = match (pr.role, pr.review, pr.checks) {
        (PrRole::Reviewer { requested: true }, _, _) => "review requested",
        (_, ReviewDecision::ChangesRequested, _) => "changes requested",
        (_, _, Checks::Failing) => "checks failing",
        (_, ReviewDecision::Approved, _) => "approved",
        (_, _, Checks::Pending) => "checks running",
        (_, _, Checks::Passing) => "checks passed",
        (_, _, Checks::None) => return state.to_owned(),
    };
    format!("{state}, {detail}")
}

/// The latest message that mentions the user and that the user has not
/// answered since, among `messages`.
fn unanswered_mention(messages: &[Message]) -> Option<&Message> {
    let start = messages
        .iter()
        .rposition(|message| message.from_me)
        .map_or(0, |mine| mine.saturating_add(1));
    messages
        .get(start..)
        .unwrap_or_default()
        .iter()
        .rev()
        .find(|message| message.mentions_me && !message.from_me)
}

/// Messages after the user's last reply in a Slack thread.
#[must_use]
pub fn unanswered(slack: &SlackThread) -> &[Message] {
    let start = slack
        .messages
        .iter()
        .rposition(|message| message.from_me)
        .map_or(0, |mine| mine.saturating_add(1));
    slack.messages.get(start..).unwrap_or_default()
}

/// When `thread` last asked something of the user: its latest
/// [`ThreadContext::ask`], else its latest update.
#[must_use]
pub fn asked_at(thread: &Thread) -> Timestamp {
    thread
        .contexts
        .iter()
        .filter_map(|context| context.ask)
        .max()
        .unwrap_or(thread.updated_at)
}

/// Whether `thread` waits for the user to take up an ask. Snoozed and
/// settled threads do not.
#[must_use]
pub fn asks(thread: &Thread) -> bool {
    matches!(
        thread.state,
        ThreadState::Inbox | ThreadState::Todo | ThreadState::Waiting
    ) && (thread.state == ThreadState::Todo
        || thread.contexts.iter().any(|context| context.ask.is_some()))
}

/// What Start does for a thread that [`asks`], so its button can say so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartKind {
    /// Moves a to-do ticket to in progress in Jira, and the item to My work
    /// unless it is there already
    Ticket { in_my_work: bool },
    /// Takes up a new ask of an item already in My work
    TakeUp,
    /// Moves the item to My work
    Move,
}

impl StartKind {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ticket { .. } | Self::Move => "Start",
            Self::TakeUp => "Take up",
        }
    }

    #[must_use]
    pub const fn pending_label(self) -> &'static str {
        match self {
            Self::Ticket { .. } | Self::Move => "Starting…",
            Self::TakeUp => "Taking up…",
        }
    }

    #[must_use]
    pub const fn retry_label(self) -> &'static str {
        match self {
            Self::Ticket { .. } | Self::Move => "Retry start",
            Self::TakeUp => "Retry take up",
        }
    }

    #[must_use]
    pub const fn tip(self) -> &'static str {
        match self {
            Self::Ticket { in_my_work: false } => {
                "Move to My work. A linked to-do ticket moves to In progress in Jira."
            }
            Self::Ticket { in_my_work: true } => {
                "Take up the new ask. A linked to-do ticket moves to In progress in Jira."
            }
            Self::TakeUp => "Take up the new ask and mark it as needing your reply.",
            Self::Move => "Move to My work.",
        }
    }

    /// What a failure message follows, such as `Could not start`.
    #[must_use]
    pub const fn failure(self) -> &'static str {
        match self {
            Self::Ticket { .. } | Self::Move => "Could not start",
            Self::TakeUp => "Could not take up",
        }
    }
}

/// What Start would do for `thread`, or `None` when it asks nothing.
#[must_use]
pub fn start_kind(thread: &Thread) -> Option<StartKind> {
    if !asks(thread) {
        return None;
    }
    let moves_ticket = thread.contexts.iter().any(
        |context| matches!(&context.context, Context::Ticket(ticket) if ticket.moves_on_start()),
    );
    let in_my_work = thread.state == ThreadState::Inbox;
    if moves_ticket {
        return Some(StartKind::Ticket { in_my_work });
    }
    if in_my_work {
        return Some(StartKind::TakeUp);
    }
    Some(StartKind::Move)
}

/// Whether any context of `thread` is unread
#[must_use]
pub fn is_unread(thread: &Thread) -> bool {
    thread
        .contexts
        .iter()
        .any(|context| context.unread.is_some())
}

/// How many of `threads` are unread, which the Todo switch highlights
#[must_use]
pub fn unread_count(threads: &[Arc<Thread>]) -> usize {
    threads.iter().filter(|thread| is_unread(thread)).count()
}

/// The keys of the contexts at `indexes` of `thread` that can be read or
/// unread: all but notes
#[must_use]
pub fn readable_keys(thread: &Thread, indexes: impl IntoIterator<Item = usize>) -> Vec<String> {
    indexes
        .into_iter()
        .filter_map(|index| thread.contexts.get(index))
        .filter(|context| !matches!(context.context, Context::Note(_)))
        .map(|context| context.context.key())
        .collect()
}

/// The latest activity by someone else in the contexts at `indexes` of
/// `thread`, as unread state counts it
#[must_use]
pub fn latest_activity(thread: &Thread, indexes: &[usize]) -> Option<Timestamp> {
    indexes
        .iter()
        .filter_map(|&index| thread.contexts.get(index))
        .filter_map(engine::latest_activity)
        .max()
}

/// The unread contexts of `threads` whose keys `wanted` accepts, each with
/// the latest activity the user sees in it, which marking it read reads
/// through
#[must_use]
pub fn unread_activity<'a>(
    threads: impl IntoIterator<Item = &'a Thread>,
    wanted: impl Fn(&str) -> bool,
) -> Vec<(String, Option<Timestamp>)> {
    threads
        .into_iter()
        .flat_map(|thread| &thread.contexts)
        .filter(|context| context.unread.is_some())
        .map(|context| (context.context.key(), engine::latest_activity(context)))
        .filter(|(key, _)| wanted(key))
        .collect()
}

/// How long a tab stays in view before it counts as read, in milliseconds
pub const READ_DWELL_MS: u32 = 1000;

/// Waits for a shown tab to stay in view for [`READ_DWELL_MS`] before it
/// counts as read. Showing another tab, or new activity in the shown one,
/// starts a new wait, and a wait that ends after that is stale.
#[derive(Debug, Default)]
pub struct Dwell {
    serial: u64,
    shown: Vec<String>,
    /// [`HandUnread::serial`] when the wait started
    hand_serial: u64,
}

impl Dwell {
    /// Starts a wait for the contexts with `keys`, returning its serial.
    pub fn show(&mut self, keys: Vec<String>, hand: &HandUnread) -> u64 {
        self.serial = self.serial.wrapping_add(1);
        self.shown = keys;
        self.hand_serial = hand.serial;
        self.serial
    }

    /// The contexts to mark read when the wait `serial` ends, or `None` when
    /// another wait started since. Contexts the user marked unread during
    /// the wait stay unread.
    #[must_use]
    pub fn due(&self, serial: u64, hand: &HandUnread) -> Option<Vec<String>> {
        (serial == self.serial).then(|| {
            self.shown
                .iter()
                .filter(|key| !hand.marked_since(key, self.hand_serial))
                .cloned()
                .collect()
        })
    }
}

/// When the user last marked each context unread by hand, so a [`Dwell`]
/// that started before does not read it right away
#[derive(Debug, Default)]
pub struct HandUnread {
    serial: u64,
    marked: HashMap<String, u64>,
}

impl HandUnread {
    /// Records that the user marked the contexts with `keys` unread
    pub fn mark(&mut self, keys: &[String]) {
        self.serial = self.serial.wrapping_add(1);
        for key in keys {
            self.marked.insert(key.clone(), self.serial);
        }
    }

    fn marked_since(&self, key: &str, serial: u64) -> bool {
        self.marked.get(key).is_some_and(|&marked| marked > serial)
    }
}

/// The first message someone else wrote after `since`, which a "New"
/// divider sits above
#[must_use]
pub fn first_unread(messages: &[Message], since: Option<Timestamp>) -> Option<usize> {
    let since = since?;
    messages
        .iter()
        .position(|message| !message.from_me && !message.is_informational() && message.at > since)
}

/// How long a pause starts a new group of messages under the same author.
const MESSAGE_GROUP_GAP: SignedDuration = SignedDuration::from_mins(10);

/// Whether the message at `index` shows its author line: the first message,
/// one by another author, or one after a pause of over ten minutes.
#[must_use]
pub fn starts_group(messages: &[Message], index: usize) -> bool {
    let previous = index.checked_sub(1).and_then(|before| messages.get(before));
    let (Some(previous), Some(message)) = (previous, messages.get(index)) else {
        return true;
    };
    previous.author.id != message.author.id
        || message.at.duration_since(previous.at) > MESSAGE_GROUP_GAP
}

/// A Slack conversation as an expanded item shows it: the `earlier`
/// messages, then the unanswered `new` ones.
#[derive(Debug, PartialEq, Eq)]
pub struct SlackHistory<'a> {
    pub earlier: &'a [Message],
    pub new: &'a [Message],
    /// Hide `earlier` behind a toggle. A thread the user started shows in
    /// full, and so does one with nothing new.
    pub fold: bool,
}

#[must_use]
pub fn slack_history(slack: &SlackThread) -> SlackHistory<'_> {
    let new = unanswered(slack);
    let (earlier, _) = slack
        .messages
        .split_at(slack.messages.len().saturating_sub(new.len()));
    let started_by_me = slack
        .messages
        .first()
        .is_some_and(|message| message.from_me);
    SlackHistory {
        earlier,
        new,
        fold: !started_by_me && !new.is_empty() && !earlier.is_empty(),
    }
}

/// Threads sorted into the outline's sections.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Groups {
    /// Most recently updated first.
    pub inbox: Vec<Arc<Thread>>,
    /// Threads with an ask the user has not taken up and that are not in
    /// `inbox` yet. Most recently asked first.
    pub todo: Vec<Arc<Thread>>,
    /// Most recently updated first.
    pub waiting: Vec<Arc<Thread>>,
    /// Soonest to wake first.
    pub snoozed: Vec<Arc<Thread>>,
    /// Most recently settled first.
    pub settled: Vec<Arc<Thread>>,
    /// Unread threads in any state, most recently updated first.
    pub unread: Vec<Arc<Thread>>,
    /// Threads that are not settled with a pull request that
    /// [awaits the user's review](PullRequest::awaits_my_review), most
    /// recently updated first.
    pub reviews: Vec<Arc<Thread>>,
    /// Threads that are not settled with an open or draft pull request of
    /// the user's own, most recently updated first.
    pub my_prs: Vec<Arc<Thread>>,
    inbox_unread: usize,
    todo_unread: usize,
    reviews_unread: usize,
    my_prs_unread: usize,
}

impl Groups {
    #[must_use]
    pub fn of(threads: &[Arc<Thread>]) -> Self {
        let mut groups = Self::default();
        for thread in threads {
            let unread = is_unread(thread);
            let add = |list: &mut Vec<Arc<Thread>>, count: &mut usize| {
                list.push(Arc::clone(thread));
                *count = count.saturating_add(usize::from(unread));
            };
            match thread.state {
                ThreadState::Inbox => add(&mut groups.inbox, &mut groups.inbox_unread),
                ThreadState::Todo => add(&mut groups.todo, &mut groups.todo_unread),
                ThreadState::Waiting => groups.waiting.push(Arc::clone(thread)),
                ThreadState::Snoozed { .. } => groups.snoozed.push(Arc::clone(thread)),
                ThreadState::Settled { .. } => groups.settled.push(Arc::clone(thread)),
            }
            if unread {
                groups.unread.push(Arc::clone(thread));
            }
            if !matches!(thread.state, ThreadState::Settled { .. }) {
                let (review, mine) = open_pull_request_roles(thread);
                if review {
                    add(&mut groups.reviews, &mut groups.reviews_unread);
                }
                if mine {
                    add(&mut groups.my_prs, &mut groups.my_prs_unread);
                }
            }
        }
        for list in [
            &mut groups.inbox,
            &mut groups.waiting,
            &mut groups.unread,
            &mut groups.reviews,
            &mut groups.my_prs,
        ] {
            list.sort_by_key(|thread| Reverse(thread.updated_at));
        }
        groups
            .todo
            .sort_by_cached_key(|thread| Reverse(asked_at(thread)));
        groups.snoozed.sort_by_key(|thread| mark_time(thread.state));
        groups
            .settled
            .sort_by_key(|thread| Reverse(mark_time(thread.state)));
        groups
    }
}

impl Groups {
    /// The threads of `section`. Needs attention lists requests instead.
    #[must_use]
    pub fn section(&self, section: Section) -> &[Arc<Thread>] {
        match section {
            Section::Attention => &[],
            Section::Inbox => &self.inbox,
            Section::Todo => &self.todo,
            Section::Unread => &self.unread,
            Section::Reviews => &self.reviews,
            Section::MyPrs => &self.my_prs,
        }
    }

    /// How many threads in `section` are unread.
    #[must_use]
    pub const fn section_unread(&self, section: Section) -> usize {
        match section {
            Section::Attention => 0,
            Section::Inbox => self.inbox_unread,
            Section::Todo => self.todo_unread,
            Section::Unread => self.unread.len(),
            Section::Reviews => self.reviews_unread,
            Section::MyPrs => self.my_prs_unread,
        }
    }

    /// The threads of shelf `which`.
    #[must_use]
    pub fn shelf(&self, which: Shelf) -> &[Arc<Thread>] {
        match which {
            Shelf::Waiting => &self.waiting,
            Shelf::Snoozed => &self.snoozed,
            Shelf::Settled => &self.settled,
        }
    }
}

/// Whether `thread` has pull requests that await the user's review, and open
/// or draft ones the user authored.
fn open_pull_request_roles(thread: &Thread) -> (bool, bool) {
    let mut review = false;
    let mut mine = false;
    for context in &thread.contexts {
        if let Context::PullRequest(pr) = &context.context {
            review |= pr.awaits_my_review();
            mine |= matches!(pr.role, PrRole::Author)
                && matches!(pr.state, PrState::Open | PrState::Draft);
            if review && mine {
                break;
            }
        }
    }
    (review, mine)
}

const fn mark_time(state: ThreadState) -> Option<Timestamp> {
    match state {
        ThreadState::Snoozed { until: at } | ThreadState::Settled { at } => Some(at),
        ThreadState::Inbox | ThreadState::Todo | ThreadState::Waiting => None,
    }
}

/// The one-click fix offered for `context`, if any.
#[must_use]
pub fn context_action<'a>(context: &Context, actions: &'a [Action]) -> Option<&'a Action> {
    actions.iter().find(|action| match (action, context) {
        (Action::TransitionTicket { key, .. }, Context::Ticket(ticket)) => *key == ticket.key,
        (Action::ShareForReview { repo, number }, Context::PullRequest(pr)) => {
            *repo == pr.repo && *number == pr.number
        }
        (Action::ShareStack { repo, numbers }, Context::PullRequest(pr)) => {
            *repo == pr.repo && numbers.contains(&pr.number)
        }
        _ => false,
    })
}

/// The button text of a one-click fix.
#[must_use]
pub fn action_label(action: &Action) -> String {
    match action {
        Action::TransitionTicket { to_status, .. } => format!("Move to {to_status}"),
        Action::ShareForReview { .. } => "Share for review".to_owned(),
        Action::ShareStack { numbers, .. } => format!("Share stack ({})", numbers.len()),
    }
}

/// The short key beside a work item's title: its ticket key, else the number
/// of its first pull request.
#[must_use]
pub fn key(thread: &Thread) -> Option<String> {
    let contexts = || thread.contexts.iter().map(|context| &context.context);
    contexts()
        .find_map(|context| match context {
            Context::Ticket(ticket) => Some(ticket.key.to_string()),
            Context::PullRequest(PullRequest { ticket, .. })
            | Context::Slack(SlackThread { ticket, .. }) => {
                ticket.as_ref().map(ToString::to_string)
            }
            Context::Note(_) => None,
        })
        .or_else(|| {
            contexts().find_map(|context| match context {
                Context::PullRequest(pr) => Some(format!("#{}", pr.number)),
                _ => None,
            })
        })
}

/// The part of the outline on show. Search results replace it while a query
/// is typed. The navigator lists them all; the header switches between Needs
/// attention, My work, and Todo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Section {
    /// What needs the user, by request instead of by thread
    #[default]
    Attention,
    Inbox,
    Todo,
    Unread,
    Reviews,
    MyPrs,
}

impl Section {
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Attention => "Needs attention",
            Self::Inbox => "My work",
            Self::Todo => "Todo",
            Self::Unread => "Unread",
            Self::Reviews => "PR reviews",
            Self::MyPrs => "My PRs",
        }
    }
}

/// A collapsible section pinned under the outline. It opens above its header
/// without replacing the [`Section`] on show; the webview remembers which
/// are open by their serialized names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shelf {
    Waiting,
    Snoozed,
    Settled,
}

impl Shelf {
    /// In the order the bar lists them.
    pub const ALL: [Self; 3] = [Self::Waiting, Self::Snoozed, Self::Settled];

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Waiting => "Waiting",
            Self::Snoozed => "Snoozed",
            Self::Settled => "Settled",
        }
    }

    /// For DOM ids.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Snoozed => "snoozed",
            Self::Settled => "settled",
        }
    }
}

/// One tab of an expanded work item: a ticket, a pull request, a Slack
/// conversation, or all of the item's notes together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    /// Stable across syncs, so a chosen tab survives them: the context key,
    /// or `notes`.
    pub key: String,
    pub label: String,
    pub icon: ContextIcon,
    /// The label in full, for a tooltip when the label is shortened.
    pub title: String,
    /// Nothing is left to do in it.
    pub done: bool,
    /// Someone else wrote in it since the user last read it, or the user
    /// marked it unread.
    pub unread: bool,
    /// Its ticket waits on another that is not done, as [`blocked_by`] says.
    pub blocked: Option<String>,
    /// The quick Done button beside the tab; `None` for notes, which have
    /// no status.
    pub quick_done: Option<QuickDone>,
    /// Indexes into the thread's contexts.
    pub contexts: Vec<usize>,
}

const NOTES_TAB: &str = "notes";

impl Tab {
    /// The keys of its contexts that can be read or unread: none for notes
    #[must_use]
    pub fn readable_keys(&self) -> Vec<String> {
        if self.key == NOTES_TAB {
            Vec::new()
        } else {
            vec![self.key.clone()]
        }
    }
}

/// What blocks `tickets`, such as `Is blocked by OPS-7, OPS-9`, or `None` when
/// no ticket that is not done blocks them. The wording is Jira's.
pub fn blocked_by<'a>(tickets: impl IntoIterator<Item = &'a Ticket>) -> Option<String> {
    let mut wording: Option<&str> = None;
    let mut keys: Vec<&str> = Vec::new();
    for link in tickets.into_iter().flat_map(Ticket::unresolved_blockers) {
        wording.get_or_insert_with(|| link.label());
        if !keys.contains(&link.other.key.as_str()) {
            keys.push(link.other.key.as_str());
        }
    }
    let wording = wording?;
    let mut out = String::with_capacity(
        wording
            .len()
            .saturating_add(1)
            .saturating_add(keys.len().saturating_mul(10)),
    );
    push_sentence_case(&mut out, wording);
    out.push(' ');
    for (index, key) in keys.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(key);
    }
    Some(out)
}

/// The tickets of `thread` that wait on a ticket that is not done
#[must_use]
pub fn thread_blocked_by(thread: &Thread) -> Option<String> {
    blocked_by(
        thread
            .contexts
            .iter()
            .filter_map(|context| match &context.context {
                Context::Ticket(ticket) => Some(ticket),
                _ => None,
            }),
    )
}

/// `is blocked by` becomes `Is blocked by`.
fn sentence_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    push_sentence_case(&mut out, text);
    out
}

fn push_sentence_case(out: &mut String, text: &str) {
    let mut chars = text.chars();
    if let Some(first) = chars.next() {
        for upper in first.to_uppercase() {
            out.push(upper);
        }
        out.push_str(chars.as_str());
    }
}

/// One line of a ticket's relations: how they relate, then the tickets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationRow {
    /// Such as `Parent` or Jira's `Is blocked by`
    pub label: String,
    /// The tickets block this one and some are not done yet
    pub blocking: bool,
    pub tickets: Vec<RelatedTicket>,
}

/// A ticket's parent, then its sub-tasks, then its links grouped by how they
/// read, those that block it first.
#[must_use]
pub fn relation_rows(relations: &Relations) -> Vec<RelationRow> {
    let mut rows = Vec::new();
    if let Some(parent) = &relations.parent {
        rows.push(RelationRow {
            label: "Parent".to_owned(),
            blocking: false,
            tickets: vec![parent.clone()],
        });
    }
    if !relations.children.is_empty() {
        rows.push(RelationRow {
            label: "Sub-tasks".to_owned(),
            blocking: false,
            tickets: relations.children.clone(),
        });
    }
    let mut links: Vec<RelationRow> = Vec::new();
    for link in &relations.links {
        let label = sentence_case(link.label());
        let unresolved = link.blocks_this() && link.other.category != Some(StatusCategory::Done);
        if let Some(row) = links.iter_mut().find(|row| row.label == label) {
            row.blocking |= unresolved;
            row.tickets.push(link.other.clone());
        } else {
            links.push(RelationRow {
                label,
                blocking: unresolved,
                tickets: vec![link.other.clone()],
            });
        }
    }
    links.sort_by_key(|row| !row.blocking);
    rows.extend(links);
    rows
}

/// One relation the add-link form offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationChoice {
    /// Stable across loading the link types, for the select's value
    pub value: String,
    /// Jira's wording, such as `Is blocked by`
    pub label: String,
    pub relation: NewRelation,
}

/// What a ticket can become toward another: each side of each link type in
/// Jira's wording, blocking ones first, then child of and parent of. A type
/// that reads the same both ways, such as `relates to`, is offered once.
#[must_use]
pub fn relation_choices(types: &[LinkType]) -> Vec<RelationChoice> {
    let mut ordered = types.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|kind| !kind.is_blocking());
    let mut choices = Vec::new();
    for kind in ordered {
        let wording = |side: &str| {
            if side.trim().is_empty() {
                sentence_case(&kind.name)
            } else {
                sentence_case(side)
            }
        };
        let (inward, outward) = (wording(&kind.inward), wording(&kind.outward));
        let mut push = |label: String, direction: LinkDirection, side: &str| {
            choices.push(RelationChoice {
                value: format!("{side}:{}", kind.name),
                label,
                relation: NewRelation::Link {
                    link_type: kind.name.clone(),
                    direction,
                },
            });
        };
        if inward != outward {
            push(inward, LinkDirection::Inward, "inward");
        }
        push(outward, LinkDirection::Outward, "outward");
    }
    choices.push(RelationChoice {
        value: "child".to_owned(),
        label: "Child of".to_owned(),
        relation: NewRelation::ChildOf,
    });
    choices.push(RelationChoice {
        value: "parent".to_owned(),
        label: "Parent of".to_owned(),
        relation: NewRelation::ParentOf,
    });
    choices
}

/// The other ticket of a new relation, as typed: surrounding space and case
/// do not matter, and the input shows it in capitals.
///
/// # Errors
///
/// Why the text cannot be sent: it is empty, not a ticket key, or `this`.
pub fn other_ticket_key(input: &str, this: &TicketKey) -> Result<TicketKey, String> {
    let key = typed_ticket_key(input)?;
    if key == *this {
        return Err(format!("{key} cannot be related to itself"));
    }
    Ok(key)
}

/// The key the user typed, in any case, or why it is not one
///
/// # Errors
///
/// A message for blank text or text that is not a ticket key.
pub fn typed_ticket_key(input: &str) -> Result<TicketKey, String> {
    let typed = input.trim().to_ascii_uppercase();
    if typed.is_empty() {
        return Err("Enter a ticket key, such as OPS-123".to_owned());
    }
    TicketKey::parse(&typed).ok_or_else(|| format!("{typed} is not a ticket key"))
}

/// Whether the Jira site has the link type an added ticket is linked with
#[must_use]
pub fn can_link_added(types: &[LinkType]) -> bool {
    types
        .iter()
        .any(|kind| kind.name.eq_ignore_ascii_case(RELATES))
}

/// The add-ticket form: the typed key, whether to link it in Jira too, and
/// where the request stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TicketForm {
    pub input: String,
    pub link: bool,
    pub phase: LinkPhase,
}

impl TicketForm {
    #[must_use]
    pub const fn sending(&self) -> bool {
        matches!(self.phase, LinkPhase::Sending)
    }

    /// The message to show, if the last try failed
    #[must_use]
    pub fn problem(&self) -> Option<&str> {
        match &self.phase {
            LinkPhase::Invalid(message) | LinkPhase::Failed(message) => Some(message),
            LinkPhase::Editing | LinkPhase::Sending => None,
        }
    }

    /// Takes new text, clearing the last problem
    pub fn edit(&mut self, input: String) {
        if self.sending() {
            return;
        }
        self.input = input;
        self.phase = LinkPhase::Editing;
    }

    /// Validates the key and returns it to send, or keeps the reason it
    /// cannot be sent. Sends nothing while a request runs.
    pub fn submit(&mut self) -> Option<TicketKey> {
        if self.sending() {
            return None;
        }
        match typed_ticket_key(&self.input) {
            Ok(key) => {
                self.phase = LinkPhase::Sending;
                Some(key)
            }
            Err(message) => {
                self.phase = LinkPhase::Invalid(message);
                None
            }
        }
    }

    /// Shows why the request failed, keeping the typed key.
    pub fn fail(&mut self, message: String) {
        self.phase = LinkPhase::Failed(message);
    }
}

/// A work item a context can move to
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveTarget {
    pub id: ThreadId,
    pub title: String,
    pub project: Option<String>,
}

/// How many work items the move form lists
const MOVE_TARGETS: usize = 8;

/// The work items a context of `from` can move to: the others that are not
/// settled, in inbox order, whose title, project, or id has every word of
/// `query`, ignoring case
#[must_use]
pub fn move_targets(threads: &[Arc<Thread>], from: &ThreadId, query: &str) -> Vec<MoveTarget> {
    let words = query
        .split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>();
    threads
        .iter()
        .filter(|thread| thread.id != *from)
        .filter(|thread| !matches!(thread.state, ThreadState::Settled { .. }))
        .filter(|thread| {
            words.iter().all(|word| {
                let matches = |text: &str| {
                    if text.is_ascii() {
                        contains_ascii_ci(text.as_bytes(), word.as_bytes())
                    } else {
                        text.to_lowercase().contains(word)
                    }
                };
                matches(&thread.title)
                    || thread.project.as_deref().is_some_and(matches)
                    || matches(thread.id.as_str())
            })
        })
        .take(MOVE_TARGETS)
        .map(|thread| MoveTarget {
            id: thread.id.clone(),
            title: thread.title.clone(),
            project: thread.project.clone(),
        })
        .collect()
}

/// The add-link form: the chosen relation, the typed key, and where the
/// request stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkForm {
    /// [`RelationChoice::value`]; the first choice until the user picks one
    pub choice: Option<String>,
    pub input: String,
    pub phase: LinkPhase,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LinkPhase {
    #[default]
    Editing,
    /// The key was not sent, for this reason
    Invalid(String),
    Sending,
    /// Jira or tocca refused, with this message
    Failed(String),
}

impl LinkForm {
    /// The chosen relation among `choices`
    #[must_use]
    pub fn chosen<'a>(&self, choices: &'a [RelationChoice]) -> Option<&'a RelationChoice> {
        self.choice
            .as_ref()
            .and_then(|value| choices.iter().find(|choice| &choice.value == value))
            .or_else(|| choices.first())
    }

    #[must_use]
    pub const fn sending(&self) -> bool {
        matches!(self.phase, LinkPhase::Sending)
    }

    /// The message to show, if the last try failed
    #[must_use]
    pub fn problem(&self) -> Option<&str> {
        match &self.phase {
            LinkPhase::Invalid(message) | LinkPhase::Failed(message) => Some(message),
            LinkPhase::Editing | LinkPhase::Sending => None,
        }
    }

    /// Takes new text, clearing the last problem
    pub fn edit(&mut self, input: String) {
        if self.sending() {
            return;
        }
        self.input = input;
        self.phase = LinkPhase::Editing;
    }

    /// Validates the key and returns what to send, or keeps the reason it
    /// cannot be sent. Sends nothing while a request runs.
    pub fn submit(
        &mut self,
        this: &TicketKey,
        choices: &[RelationChoice],
    ) -> Option<(NewRelation, TicketKey)> {
        if self.sending() {
            return None;
        }
        let relation = self.chosen(choices)?.relation.clone();
        match other_ticket_key(&self.input, this) {
            Ok(other) => {
                self.phase = LinkPhase::Sending;
                Some((relation, other))
            }
            Err(message) => {
                self.phase = LinkPhase::Invalid(message);
                None
            }
        }
    }

    /// Shows why the request failed, keeping the typed key.
    pub fn fail(&mut self, message: String) {
        self.phase = LinkPhase::Failed(message);
    }
}

/// The tabs of an expanded work item: the ticket first, then thread order.
/// Tabs that would share a label name their repository, channel, or ticket
/// instead. Slack threads in one channel go by the pull requests they link
/// to, or else by how they start, with the channel in their title, and get a
/// number when that is shared too.
#[must_use]
pub fn tabs(thread: &Thread) -> Vec<Tab> {
    let mut tabs: Vec<Tab> = Vec::new();
    for (
        index,
        ThreadContext {
            context,
            turn,
            manual,
            unread,
            ..
        },
    ) in thread.contexts.iter().enumerate()
    {
        if matches!(context, Context::Note(_))
            && let Some(notes) = tabs.iter_mut().find(|tab| tab.key == NOTES_TAB)
        {
            notes.contexts.push(index);
            "Notes".clone_into(&mut notes.label);
            "Notes".clone_into(&mut notes.title);
            continue;
        }
        let (key, label) = match context {
            Context::Ticket(_) => (context.key(), "Jira".to_owned()),
            Context::PullRequest(pr) => (context.key(), format!("#{}", pr.number)),
            Context::Slack(_) => (context.key(), "Slack".to_owned()),
            Context::Note(_) => (NOTES_TAB.to_owned(), "Note".to_owned()),
        };
        tabs.push(Tab {
            key,
            title: label.clone(),
            label,
            icon: ContextIcon::for_context(context),
            done: *turn == Turn::Done && !matches!(context, Context::Note(_)),
            unread: unread.is_some(),
            blocked: match context {
                Context::Ticket(ticket) => blocked_by([ticket]),
                _ => None,
            },
            quick_done: (!matches!(context, Context::Note(_)))
                .then(|| QuickDone::new(*manual, *turn == Turn::Done)),
            contexts: vec![index],
        });
    }
    if tabs.len() <= 1 {
        return tabs;
    }
    let first_context = |tab: &Tab| {
        tab.contexts
            .first()
            .and_then(|&index| thread.contexts.get(index))
            .map(|context| &context.context)
    };
    relabel_shared(&mut tabs, |tab| {
        let label = long_label(first_context(tab)?);
        Some((label.clone(), label))
    });
    let mut linked: Option<Vec<(&str, u64)>> = None;
    relabel_shared(&mut tabs, |tab| match first_context(tab)? {
        Context::Slack(slack) => {
            let linked = linked.get_or_insert_with(|| linked_pull_requests(thread));
            let numbers = slack_pull_requests(slack, linked);
            let detail = if numbers.is_empty() {
                opening(slack)?
            } else {
                format!("PR {numbers}")
            };
            Some((detail.clone(), format!("{} · {detail}", tab.label)))
        }
        _ => None,
    });
    number_shared(&mut tabs);
    tabs.sort_by_key(|tab| tab.icon != ContextIcon::Ticket);
    tabs
}

fn has_duplicate_labels(tabs: &[Tab]) -> bool {
    for (index, tab) in tabs.iter().enumerate() {
        if tabs
            .get(index.saturating_add(1)..)
            .is_some_and(|rest| rest.iter().any(|other| other.label == tab.label))
        {
            return true;
        }
    }
    false
}

/// Numbers the second and later tabs of each label that is still shared,
/// such as `Release notes (2)`.
fn number_shared(tabs: &mut [Tab]) {
    if !has_duplicate_labels(tabs) {
        return;
    }
    let labels = tabs.iter().map(|tab| tab.label.clone()).collect::<Vec<_>>();
    for (index, tab) in tabs.iter_mut().enumerate() {
        let before = labels
            .iter()
            .take(index)
            .filter(|label| **label == tab.label)
            .count();
        if before > 0 {
            let number = before.saturating_add(1);
            tab.label = format!("{} ({number})", tab.label);
            tab.title = format!("{} ({number})", tab.title);
        }
    }
}

/// Renames each tab whose label another tab shares to the `(label, title)`
/// that `rename` gives.
fn relabel_shared(tabs: &mut [Tab], mut rename: impl FnMut(&Tab) -> Option<(String, String)>) {
    if !has_duplicate_labels(tabs) {
        return;
    }
    let labels = tabs.iter().map(|tab| tab.label.clone()).collect::<Vec<_>>();
    for tab in tabs.iter_mut() {
        if labels.iter().filter(|label| **label == tab.label).count() < 2 {
            continue;
        }
        if let Some((label, title)) = rename(tab) {
            tab.label = label;
            tab.title = title;
        }
    }
}

/// `(repo, number)` of the thread's pull requests
fn linked_pull_requests(thread: &Thread) -> Vec<(&str, u64)> {
    thread
        .contexts
        .iter()
        .filter_map(|context| match &context.context {
            Context::PullRequest(pr) => Some((pr.repo.as_str(), pr.number)),
            _ => None,
        })
        .collect()
}

/// The numbers of the pull requests a Slack thread links to, those of
/// `linked` first and only them when there are any, such as `515, 122`.
fn slack_pull_requests(slack: &SlackThread, linked: &[(&str, u64)]) -> String {
    let mut found: Vec<(&str, u64)> = Vec::new();
    for message in &slack.messages {
        for word in message.text.split(['<', '>', '|', ' ', '\n', '(', ')']) {
            if let Some((repo, number)) = pull_request_url(word)
                && !found.contains(&(repo, number))
            {
                found.push((repo, number));
            }
        }
    }
    let any_linked = found.iter().any(|entry| linked.contains(entry));
    let mut out = String::new();
    for (repo, number) in found {
        if any_linked && !linked.contains(&(repo, number)) {
            continue;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        let _ = write!(out, "{number}");
    }
    out
}

/// How a Slack thread starts, cut to a few words
fn opening(slack: &SlackThread) -> Option<String> {
    const OPENING_CHARS: usize = 24;
    let text = mrkdwn::plain(&slack.messages.first()?.text);
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let Some((cut, _)) = text.char_indices().nth(OPENING_CHARS) else {
        return Some(text.to_owned());
    };
    let prefix = text.get(..cut).unwrap_or(text).trim_end();
    Some(format!("{prefix}…"))
}

/// `tabs` in the user's saved order: tabs it names first, in its order, then
/// the others as they come.
#[must_use]
pub fn order_tabs(mut tabs: Vec<Tab>, saved: Option<&[String]>) -> Vec<Tab> {
    let Some(saved) = saved else {
        return tabs;
    };
    tabs.sort_by_key(|tab| {
        saved
            .iter()
            .position(|key| *key == tab.key)
            .unwrap_or(usize::MAX)
    });
    tabs
}

/// The order to save after dragging the tab `key` of `shown` onto `target`,
/// or to the end for `None`. It takes the target's place, so the target and
/// the tabs between them shift one place toward where it came from. Saved
/// keys of tabs not shown now stay after the shown ones, so a tab that comes
/// back keeps its place among them.
#[must_use]
pub fn move_tab(
    shown: &[String],
    saved: Option<&[String]>,
    key: &str,
    target: Option<&str>,
) -> Vec<String> {
    let mut order = shown
        .iter()
        .filter(|shown| *shown != key)
        .cloned()
        .collect::<Vec<_>>();
    let from = shown.iter().position(|shown| shown == key);
    let at = target
        .and_then(|target| shown.iter().position(|shown| shown == target))
        .map_or(order.len(), |to| match from {
            Some(from) if from < to => to,
            _ => to.min(order.len()),
        });
    order.insert(at, key.to_owned());
    for kept in saved.unwrap_or_default() {
        if !order.contains(kept) {
            order.push(kept.clone());
        }
    }
    order
}

/// The order to save after moving the tab `key` of `shown` one place
/// toward the start (`back`) or the end. It stays put at either end.
#[must_use]
pub fn step_tab(shown: &[String], saved: Option<&[String]>, key: &str, back: bool) -> Vec<String> {
    let mut order = shown.to_vec();
    if let Some(index) = order.iter().position(|shown| shown == key) {
        let other = if back {
            index.checked_sub(1)
        } else {
            index.checked_add(1).filter(|&after| after < order.len())
        };
        if let Some(other) = other {
            order.swap(index, other);
        }
    }
    for kept in saved.unwrap_or_default() {
        if !order.contains(kept) {
            order.push(kept.clone());
        }
    }
    order
}

fn long_label(context: &Context) -> String {
    match context {
        Context::Ticket(ticket) => ticket.key.to_string(),
        Context::PullRequest(pr) => format!("{}#{}", repo_name(&pr.repo), pr.number),
        Context::Slack(slack) => channel_label(slack),
        Context::Note(_) => "Notes".to_owned(),
    }
}

/// `acme/ledger-api` becomes `ledger-api`.
#[must_use]
pub fn repo_name(repo: &str) -> &str {
    repo.rsplit('/').next().unwrap_or(repo)
}

fn channel_label(slack: &SlackThread) -> String {
    match slack.kind {
        ChannelKind::Channel => format!("#{}", slack.channel_name),
        ChannelKind::DirectMessage | ChannelKind::Group => slack.channel_name.clone(),
    }
}

/// The tab an expanded item shows: the one the user chose, while it still
/// exists. PR reviews prefers a review still to give, then the most actionable
/// tab.
#[must_use]
pub fn active_tab(thread: &Thread, tabs: &[Tab], chosen: Option<&str>, reviews: bool) -> usize {
    if let Some(index) = chosen.and_then(|key| tabs.iter().position(|tab| tab.key == key)) {
        return index;
    }
    let rank = |index: &usize| {
        let context = thread.contexts.get(*index)?;
        let priority = if context_action(&context.context, &thread.actions).is_some() {
            0_u8
        } else {
            match context.turn {
                Turn::Mine => 1,
                Turn::New => 2,
                Turn::Theirs => 3,
                Turn::Done => 4,
            }
        };
        let awaits_review = open_review(context).is_some_and(PullRequest::awaits_my_review);
        Some((reviews && !awaits_review, priority))
    };
    tabs.iter()
        .enumerate()
        .min_by_key(|(_, tab)| {
            tab.contexts
                .iter()
                .filter_map(rank)
                .min()
                .unwrap_or((true, u8::MAX))
        })
        .map_or(0, |(index, _)| index)
}

/// Only open reviews can be the focus of PR reviews.
pub const fn open_review(entry: &ThreadContext) -> Option<&PullRequest> {
    match &entry.context {
        Context::PullRequest(pr)
            if matches!(pr.role, PrRole::Reviewer { .. })
                && matches!(pr.state, PrState::Open | PrState::Draft) =>
        {
            Some(pr)
        }
        _ => None,
    }
}

/// A review with no other tabs can use the item's title and toolbar for its PR.
pub const fn single_review(thread: &Thread) -> Option<&PullRequest> {
    match thread.contexts.as_slice() {
        [entry] => open_review(entry),
        _ => None,
    }
}

/// Drop a leading ticket label only when the same key appears in the metadata.
pub fn review_title(pr: &PullRequest) -> &str {
    pr.ticket
        .as_ref()
        .and_then(|key| pr.title.strip_prefix(key.as_str()))
        .and_then(|rest| rest.strip_prefix(':'))
        .map(str::trim_start)
        .filter(|title| !title.is_empty())
        .unwrap_or(&pr.title)
}

/// Lines of a review's opening paragraph its preview shows.
const REVIEW_PREVIEW_LINES: usize = 3;

/// The opening paragraph of a review under its headings, up to
/// [`REVIEW_PREVIEW_LINES`] lines of source text, or `None` when that is the
/// whole description. A code block or table that does not fit is left out,
/// unless the body opens with it; then its first lines or rows show.
pub fn review_preview(blocks: &[Block]) -> Option<Vec<Block>> {
    // GitHub headings are bold lines followed by a gap, which the parser drops
    // before a code block. Inline code and links lose the surrounding bold
    // style when parsed as mrkdwn.
    let mut body = blocks;
    while let [Block::Line(spans), rest @ ..] = body
        && let [Block::Gap | Block::Code(_), ..] = rest
        && spans.iter().all(|span| match span {
            Span::Text { style, .. } => style.bold,
            _ => true,
        })
    {
        body = rest.strip_prefix(&[Block::Gap]).unwrap_or(rest);
    }
    let headings = blocks.len().saturating_sub(body.len());
    let mut preview = blocks.iter().take(headings).cloned().collect::<Vec<_>>();
    if let [Block::Code(code), ..] = body
        && code.lines().count() > REVIEW_PREVIEW_LINES
    {
        let opening = code.lines().take(REVIEW_PREVIEW_LINES).collect::<Vec<_>>();
        preview.push(Block::Code(opening.join("\n")));
        return Some(preview);
    }
    if let [table @ Block::Table { head, rows }, ..] = body
        && block_lines(table) > REVIEW_PREVIEW_LINES
    {
        let kept = REVIEW_PREVIEW_LINES.saturating_sub(usize::from(head.is_some()));
        preview.push(Block::Table {
            head: head.clone(),
            rows: rows.iter().take(kept).cloned().collect(),
        });
        return Some(preview);
    }
    let mut shown = 0_usize;
    for block in body {
        shown = shown.saturating_add(block_lines(block));
        if matches!(block, Block::Gap) || shown > REVIEW_PREVIEW_LINES {
            break;
        }
        preview.push(block.clone());
    }
    (!preview.is_empty() && preview.len() < blocks.len()).then_some(preview)
}

/// Lines of source text in `block`: each line of a code block, each row of
/// a table, none for a gap.
fn block_lines(block: &Block) -> usize {
    match block {
        Block::Code(code) => code.lines().count().max(1),
        Block::Table { head, rows } => rows.len().saturating_add(usize::from(head.is_some())),
        Block::Gap => 0,
        Block::Line(_) | Block::Quote(_) | Block::Item { .. } | Block::Attachment { .. } => 1,
    }
}

/// Lines a description may run to before it folds.
const FOLD_AFTER_LINES: usize = 12;
/// Lines a folded description still shows.
const FOLDED_LINES: usize = 6;

/// How many of a description's `blocks` show while it is folded, or `None`
/// when it is short enough to show whole. A code block counts each of its
/// lines; at least one block shows.
#[must_use]
pub fn folded_len(blocks: &[Block]) -> Option<usize> {
    if blocks.iter().map(block_lines).sum::<usize>() <= FOLD_AFTER_LINES {
        return None;
    }
    let mut shown = 0_usize;
    let mut count = 0_usize;
    for block in blocks {
        shown = shown.saturating_add(block_lines(block));
        if shown > FOLDED_LINES && count > 0 {
            break;
        }
        count = count.saturating_add(1);
    }
    while count > 1 && matches!(blocks.get(count.saturating_sub(1)), Some(Block::Gap)) {
        count = count.saturating_sub(1);
    }
    Some(count)
}

/// Splits `text` around mentions of the user: `@` followed by one of `names`
/// in any case. An `@` inside a word, as in an email address, and a name that
/// runs on into a longer word do not count. Each part says whether it is a
/// mention.
#[must_use]
pub fn mention_parts<'a>(text: &'a str, names: &[String]) -> Vec<(&'a str, bool)> {
    if text.is_empty() {
        return Vec::new();
    }
    if names.is_empty() || !text.contains('@') {
        return vec![(text, false)];
    }
    let mut parts = Vec::new();
    let mut consumed = 0_usize;
    for (at, _) in text.match_indices('@') {
        if at < consumed {
            continue;
        }
        let before = text.get(..at).and_then(|before| before.chars().next_back());
        if before.is_some_and(char::is_alphanumeric) {
            continue;
        }
        let Some(rest) = text.get(at..).and_then(|rest| rest.strip_prefix('@')) else {
            continue;
        };
        let Some(length) = names
            .iter()
            .filter(|name| mentions(rest, name))
            .map(String::len)
            .max()
        else {
            continue;
        };
        let end = text.len().saturating_sub(rest.len()).saturating_add(length);
        if let Some(plain) = text.get(consumed..at).filter(|plain| !plain.is_empty()) {
            parts.push((plain, false));
        }
        if let Some(mention) = text.get(at..end) {
            parts.push((mention, true));
        }
        consumed = end;
    }
    if let Some(plain) = text.get(consumed..).filter(|plain| !plain.is_empty()) {
        parts.push((plain, false));
    }
    parts
}

/// Whether `rest` starts with the whole of `name`, in any case
fn mentions(rest: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let (Some(candidate), Some(after)) = (rest.get(..name.len()), rest.get(name.len()..)) else {
        return false;
    };
    let continues = after
        .chars()
        .next()
        .is_some_and(|next| next.is_alphanumeric() || matches!(next, '_' | '-'));
    if continues {
        return false;
    }
    if name.is_ascii() {
        candidate.eq_ignore_ascii_case(name)
    } else {
        candidate.to_lowercase() == name.to_lowercase()
    }
}

/// Where a context lives, for the line above its conversation.
#[must_use]
pub fn place(context: &Context) -> String {
    match context {
        Context::Ticket(ticket) if ticket.unavailable.is_some() => ticket.key.to_string(),
        Context::Ticket(ticket) => format!("{} · {}", ticket.key, ticket.summary),
        Context::PullRequest(pr) => {
            let place = format!("{}#{} · {}", repo_name(&pr.repo), pr.number, pr.title);
            match pr.role {
                PrRole::Reviewer { .. } => format!("{place} · {}", pr.author.name),
                PrRole::Author => place,
            }
        }
        Context::Slack(slack) => channel_label(slack),
        Context::Note(_) => "Note".to_owned(),
    }
}

/// The address that opens a context where it lives. Notes live only here.
#[must_use]
pub fn context_url(context: &Context) -> Option<&str> {
    match context {
        Context::Ticket(ticket) => Some(&ticket.url),
        Context::PullRequest(pr) => Some(&pr.url),
        Context::Slack(slack) => Some(&slack.permalink),
        Context::Note(_) => None,
    }
}

/// What a work item's row says is next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextStep {
    pub text: String,
    /// The step is the user's, so it stands out.
    pub mine: bool,
}

/// The user's next step on `thread`: its one-click fix, else what its most
/// pressing context asks of them. Other threads say what they wait for or
/// until when they are snoozed. A thread waiting by hand says when its
/// reminder is due, or once due, since when nobody replied; one with an
/// unanswered question asks whether it waits on a reply.
#[must_use]
pub fn next_step(thread: &Thread, now: Timestamp, zone: &TimeZone) -> Option<NextStep> {
    let muted = |text: String| Some(NextStep { text, mine: false });
    if let Some(waiting) = thread.waiting {
        let since = time::day(waiting.at, now, zone, false);
        return match (thread.state, waiting.remind_at) {
            (ThreadState::Inbox, _) => Some(NextStep {
                text: format!("No reply since {since}"),
                mine: true,
            }),
            (_, Some(remind_at)) => {
                muted(format!("Remind {}", time::day(remind_at, now, zone, true)))
            }
            (_, None) => muted(format!("Waiting since {since}")),
        };
    }
    if thread.asked.is_some() && thread.state == ThreadState::Inbox {
        return muted("Waiting on a reply?".to_owned());
    }
    match thread.state {
        ThreadState::Snoozed { until } if presets::is_indefinite(until) => {
            return muted("Until woken".to_owned());
        }
        ThreadState::Snoozed { until } => {
            return muted(format!("Until {}", time::day(until, now, zone, true)));
        }
        ThreadState::Settled { at } => {
            return muted(format!("Settled {}", time::day(at, now, zone, false)));
        }
        ThreadState::Inbox | ThreadState::Todo | ThreadState::Waiting => {}
    }
    if let Some(action) = thread.actions.first() {
        return Some(NextStep {
            text: action_label(action),
            mine: true,
        });
    }
    let with_turn = |turn: Turn| thread.contexts.iter().find(|context| context.turn == turn);
    if let Some(context) = with_turn(Turn::Mine).or_else(|| with_turn(Turn::New)) {
        return Some(NextStep {
            text: step(&context.context, context.turn),
            mine: true,
        });
    }
    with_turn(Turn::Theirs).and_then(|context| muted(context_status(context)))
}

fn step(context: &Context, turn: Turn) -> String {
    match context {
        Context::Ticket(ticket) if turn == Turn::New => format!("Start {}", ticket.key),
        Context::Ticket(ticket)
            if let Some(mention) = unanswered_mention(&ticket.discussion.comments) =>
        {
            format!("Reply to {}", mention.author.name)
        }
        Context::Ticket(ticket) => format!("Continue {}", ticket.key),
        Context::PullRequest(pr) => pull_request_step(pr),
        Context::Slack(slack) => unanswered(slack)
            .iter()
            .rfind(|message| !message.is_informational())
            .map_or_else(
                || format!("Reply in {}", channel_label(slack)),
                |message| format!("Reply to {}", message.author.name),
            ),
        Context::Note(_) => "Note".to_owned(),
    }
}

fn pull_request_step(pr: &PullRequest) -> String {
    let number = pr.number;
    if matches!(pr.role, PrRole::Reviewer { .. }) {
        return format!("Review #{number}");
    }
    let replying_to = pr.unanswered.iter().rev().find(|message| !message.from_me);
    match (pr.review, pr.checks, replying_to, pr.state) {
        (ReviewDecision::ChangesRequested, ..) => format!("Address review on #{number}"),
        (_, Checks::Failing, ..) => format!("Fix checks on #{number}"),
        (_, _, Some(message), _) => format!("Reply to {}", message.author.name),
        (_, _, _, PrState::Draft) => format!("Finish draft #{number}"),
        (ReviewDecision::Approved, ..) => format!("Merge #{number}"),
        _ => format!("Follow up on #{number}"),
    }
}

/// A normalized search query that can be matched against many threads without
/// re-lowercasing the query or allocating per field for ASCII searches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    needle: String,
    ascii: bool,
    may_match_pr_number: bool,
}

impl SearchQuery {
    /// Returns `None` when `query` is blank.
    #[must_use]
    pub fn new(query: &str) -> Option<Self> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return None;
        }
        let needle = trimmed.to_lowercase();
        let ascii = needle.is_ascii();
        let may_match_pr_number = needle
            .as_bytes()
            .iter()
            .all(|byte| byte.is_ascii_digit() || *byte == b'#');
        Some(Self {
            needle,
            ascii,
            may_match_pr_number,
        })
    }

    fn contains(&self, text: &str) -> bool {
        if self.ascii {
            contains_ascii_ci(text.as_bytes(), self.needle.as_bytes())
        } else {
            text.to_lowercase().contains(&self.needle)
        }
    }

    /// Whether `thread` mentions this query, ignoring case, in its title,
    /// project, keys, people, or text.
    #[must_use]
    pub fn matches(&self, thread: &Thread) -> bool {
        let found = |text: &str| self.contains(text);
        let in_messages = |messages: &[Message]| {
            messages
                .iter()
                .any(|message| found(&message.author.name) || found(&message.text))
        };
        found(&thread.title)
            || thread.project.as_deref().is_some_and(found)
            || thread
                .contexts
                .iter()
                .any(|context| match &context.context {
                    Context::Ticket(ticket) => {
                        found(ticket.key.as_str())
                            || (ticket.summary != thread.title && found(&ticket.summary))
                            || found(&ticket.discussion.description)
                            || in_messages(&ticket.discussion.comments)
                    }
                    Context::PullRequest(pr) => {
                        (self.may_match_pr_number && found(&format!("#{}", pr.number)))
                            || found(&pr.repo)
                            || (pr.title != thread.title && found(&pr.title))
                            || found(&pr.description)
                            || found(&pr.author.name)
                            || in_messages(&pr.unanswered)
                    }
                    Context::Slack(slack) => {
                        (thread.project.as_deref() != Some(slack.channel_name.as_str())
                            && found(&slack.channel_name))
                            || in_messages(&slack.messages)
                    }
                    Context::Note(note) => note.text != thread.title && found(&note.text),
                })
    }
}

fn contains_ascii_ci(text: &[u8], needle: &[u8]) -> bool {
    let Some((&first, rest)) = needle.split_first() else {
        return true;
    };
    let upper = first.to_ascii_uppercase();
    text.windows(needle.len()).any(|window| {
        window.split_first().is_some_and(|(&byte, tail)| {
            (byte == first || byte == upper) && tail.eq_ignore_ascii_case(rest)
        })
    })
}

/// Whether `thread` mentions `query`, ignoring case, in its title, project,
/// keys, people, or text.
#[cfg(test)]
#[must_use]
pub fn matches(thread: &Thread, query: &str) -> bool {
    SearchQuery::new(query).is_none_or(|parsed| parsed.matches(thread))
}

/// The outline's sync status: `Syncing…` while a refresh runs or a source
/// has not synced yet, the sources whose last sync failed, or the age of the
/// oldest sync. `None` when no source is configured.
#[must_use]
pub fn sync_label(sources: &[SourceStatus], syncing: bool, now: Timestamp) -> Option<String> {
    let configured = sources
        .iter()
        .filter(|source| source.configured)
        .collect::<Vec<_>>();
    if configured.is_empty() {
        return None;
    }
    if syncing {
        return Some("Syncing…".to_owned());
    }
    let failed = configured
        .iter()
        .filter(|source| source.last_error.is_some())
        .map(|source| source.name.as_str())
        .collect::<Vec<_>>();
    if !failed.is_empty() {
        return Some(format!("{} sync failed", failed.join(", ")));
    }
    let oldest = configured
        .iter()
        .map(|source| source.last_synced_at)
        .min()
        .flatten();
    let Some(oldest) = oldest else {
        return Some("Syncing…".to_owned());
    };
    let age = time::age(oldest, now);
    Some(if age == "0m" {
        "Synced just now".to_owned()
    } else {
        format!("Synced {age} ago")
    })
}

/// Every source's last sync error, one per line, for a tooltip.
#[must_use]
pub fn sync_errors(sources: &[SourceStatus]) -> String {
    sources
        .iter()
        .filter_map(|source| {
            let error = source.last_error.as_ref()?;
            Some(format!("{}: {error}", source.name))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Which of two identical CSS animations an element runs. Switching from one
/// to the other restarts the animation, which re-adding the same class does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    /// Nothing has changed yet, so nothing animates on first render.
    #[default]
    Idle,
    A,
    B,
}

impl Phase {
    /// `a` or `b` for the current phase, empty while idle.
    #[must_use]
    pub const fn class(self, a: &'static str, b: &'static str) -> &'static str {
        match self {
            Self::Idle => "",
            Self::A => a,
            Self::B => b,
        }
    }

    const fn flip(self) -> Self {
        match self {
            Self::Idle | Self::B => Self::A,
            Self::A => Self::B,
        }
    }
}

/// Remembers a rendered value and flips its [`Phase`] each time it changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replay<T> {
    value: T,
    phase: Phase,
}

impl<T: PartialEq> Replay<T> {
    #[must_use]
    pub const fn new(value: T) -> Self {
        Self {
            value,
            phase: Phase::Idle,
        }
    }

    /// Records the value of this render and returns the phase to show.
    pub fn observe(&mut self, value: T) -> Phase {
        if value != self.value {
            self.value = value;
            self.phase = self.phase.flip();
        }
        self.phase
    }
}

/// What Undo on the toast takes back
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Undo {
    /// Returns the work item to the inbox
    Item(ThreadId),
    /// Gives the source with the key `context` the status it had before Done:
    /// the one the user set by hand, or else what tocca makes of it
    Source {
        context: String,
        restores: Option<ContextStatus>,
    },
}

/// The Undo toast at the bottom of the window. A hidden toast keeps its text
/// so it can fade out with it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Toast {
    /// Counts toasts, so a timer started for an older one leaves a newer one up.
    pub serial: u64,
    pub text: String,
    /// What brings back the work that was put away, when a rule says
    pub returns: Option<&'static str>,
    pub undo: Option<Undo>,
    pub visible: bool,
}

impl Toast {
    /// Shows `text` and what `returns` the work, and returns the serial to
    /// [`Self::expire`] it with.
    pub fn show(&mut self, text: String, returns: Option<&'static str>, undo: Undo) -> u64 {
        self.serial = self.serial.wrapping_add(1);
        self.text = text;
        self.returns = returns;
        self.undo = Some(undo);
        self.visible = true;
        self.serial
    }

    /// Hides the toast if it is still the one numbered `serial`.
    pub const fn expire(&mut self, serial: u64) {
        if self.serial == serial {
            self.visible = false;
        }
    }

    /// Hides the toast and returns what to undo, if it is showing.
    pub fn undo(&mut self) -> Option<Undo> {
        if !self.visible {
            return None;
        }
        self.visible = false;
        self.undo.clone()
    }
}

/// What brings a whole work item back after the user is done with it
pub const ITEM_RETURNS: &str = "Back when something new asks you";
/// What ends a wait set by hand
pub const WAIT_RETURNS: &str = "Back when someone replies or reviews";
/// What ends a snooze
pub const SNOOZE_RETURNS: &str = "Back at that time, whatever happens";

/// What brings `context` back after the user marks it done. A note takes no
/// such mark.
#[must_use]
pub const fn source_returns(context: &Context) -> Option<&'static str> {
    match context {
        Context::Slack(slack) => Some(match slack.kind {
            ChannelKind::Channel => "Back when someone @mentions you there",
            ChannelKind::DirectMessage | ChannelKind::Group => "Back when someone writes there",
        }),
        Context::PullRequest(_) => Some("Back when someone comments or its review changes"),
        Context::Ticket(_) => Some("Back when someone comments or its status changes"),
        Context::Note(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bench,
        domain::{JiraNotice, NoteId, Person, TicketKey, Waiting},
        fixtures,
        ui::navigator,
    };
    use claims::{assert_ok, assert_some};
    use rstest::rstest;
    use std::{hint::black_box, time::Instant};

    fn ts(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    fn fixture(title: &str) -> Thread {
        let threads = assert_some!(fixtures::threads(ts("2026-12-10T12:00:00Z")));
        assert_some!(threads.into_iter().find(|thread| thread.title == title))
    }

    #[rstest]
    #[case::started_by_me(&[true, false, false], 1, 2, false)]
    #[case::started_by_someone_else(&[false, true, false], 2, 1, true)]
    #[case::nothing_new(&[false, true], 2, 0, false)]
    #[case::never_replied(&[false, false], 0, 2, false)]
    fn slack_history_folds_only_others_threads_with_news(
        #[case] from_me: &[bool],
        #[case] earlier: usize,
        #[case] new: usize,
        #[case] fold: bool,
    ) {
        let slack = SlackThread {
            channel_id: "C-TOWERS".to_owned(),
            channel_name: "tower-planning".to_owned(),
            kind: ChannelKind::Channel,
            thread_ts: "1.000100".to_owned(),
            permalink: "https://example.test/slack/towers".to_owned(),
            messages: from_me
                .iter()
                .map(|&from_me| Message {
                    author: Person {
                        id: "pat".to_owned(),
                        name: "Pat".to_owned(),
                    },
                    from_me,
                    text: "How tall is the tower?".to_owned(),
                    at: ts("2026-12-10T12:00:00Z"),
                    url: None,
                    mentions_me: false,
                    notice: None,
                })
                .collect(),
            ticket: None,
            skipped: 0,
            skipped_mention_at: None,
        };
        let history = slack_history(&slack);
        assert_eq!(
            (history.earlier.len(), history.new.len(), history.fold),
            (earlier, new, fold)
        );
    }

    #[rstest]
    #[case::first_message(&[("pat", "12:00")], 0, true)]
    #[case::same_author_soon_after(&[("pat", "12:00"), ("pat", "12:09")], 1, false)]
    #[case::another_author(&[("pat", "12:00"), ("sam", "12:01")], 1, true)]
    #[case::after_a_pause(&[("pat", "12:00"), ("pat", "12:11")], 1, true)]
    fn messages_group_by_author_until_a_pause(
        #[case] sent: &[(&str, &str)],
        #[case] index: usize,
        #[case] expected: bool,
    ) {
        let messages = sent
            .iter()
            .map(|&(author, at)| Message {
                author: Person {
                    id: author.to_owned(),
                    name: author.to_owned(),
                },
                from_me: false,
                text: "Ready?".to_owned(),
                at: ts(&format!("2026-12-10T{at}:00Z")),
                url: None,
                mentions_me: false,
                notice: None,
            })
            .collect::<Vec<_>>();
        assert_eq!(starts_group(&messages, index), expected);
    }

    #[test]
    fn tabs_give_each_context_one_and_share_one_for_notes() {
        let mut thread = fixture("Payment holds API");
        let tab_labels = |thread: &Thread| -> Vec<String> {
            tabs(thread).into_iter().map(|tab| tab.label).collect()
        };
        assert_eq!(tab_labels(&thread), ["Jira", "#214", "Slack", "Note"]);

        let mut note = assert_some!(thread.contexts.last()).clone();
        if let Context::Note(text) = &mut note.context {
            text.id = NoteId("n-second".to_owned());
        }
        let mut other_pr = assert_some!(thread.contexts.get(1)).clone();
        if let Context::PullRequest(pr) = &mut other_pr.context {
            pr.repo = "acme/portal-web".to_owned();
        }
        thread.contexts.extend([note, other_pr]);
        let all = tabs(&thread);
        assert_eq!(
            tab_labels(&thread),
            ["Jira", "ledger-api#214", "Slack", "Notes", "portal-web#214"]
        );
        assert_eq!(assert_some!(all.get(3)).contexts, [3, 4]);
    }

    #[test]
    fn tabs_offer_quick_done_for_contexts_with_a_status_only() {
        let mut thread = fixture("Payment holds API");
        let pr = assert_some!(thread.contexts.get_mut(1));
        pr.manual = Some(ContextStatus::Done);
        pr.turn = Turn::Done;
        let quick = tabs(&thread)
            .into_iter()
            .map(|tab| tab.quick_done)
            .collect::<Vec<_>>();
        assert_eq!(
            quick,
            [
                Some(QuickDone::Mark),
                Some(QuickDone::Unmark),
                Some(QuickDone::Mark),
                None
            ]
        );
    }

    #[rstest]
    #[case::set_waiting(
        Some(ContextStatus::Waiting),
        false,
        QuickDone::Mark,
        Some(ContextStatus::Done)
    )]
    #[case::set_done(Some(ContextStatus::Done), true, QuickDone::Unmark, None)]
    #[case::derived_done(None, true, QuickDone::AutoDone, None)]
    fn quick_done_marks_done_or_hands_a_set_done_back(
        #[case] manual: Option<ContextStatus>,
        #[case] done: bool,
        #[case] expected: QuickDone,
        #[case] sets: Option<ContextStatus>,
    ) {
        let quick = QuickDone::new(manual, done);
        assert_eq!(quick, expected);
        assert_eq!(quick.sets(), sets);
    }

    /// "Payment holds API" with its Slack thread first and two more threads
    /// in its channel: one linking the item's pull request and another, and
    /// one linking nothing.
    fn crowded_channel() -> Thread {
        let mut thread = fixture("Payment holds API");
        let slack_at = assert_some!(
            thread
                .contexts
                .iter()
                .position(|context| { matches!(context.context, Context::Slack(_)) })
        );
        let original = thread.contexts.remove(slack_at);
        let with_text = |thread_ts: &str, text: &str| {
            let mut context = original.clone();
            if let Context::Slack(slack) = &mut context.context {
                thread_ts.clone_into(&mut slack.thread_ts);
                if let Some(first) = slack.messages.first_mut() {
                    text.clone_into(&mut first.text);
                }
            }
            context
        };
        let linking = with_text(
            "2.0",
            "Please review <https://github.com/brightmoor/portal-web/pull/122|portal-web#122> \
             and https://github.com/brightmoor/ledger-api/pull/214",
        );
        let unlinked = with_text("3.0", "Holds land with ORB-2108 later than planned");
        thread.contexts.insert(0, original);
        thread.contexts.extend([linking, unlinked]);
        thread
    }

    #[test]
    fn tabs_put_the_ticket_first_and_tell_threads_in_one_channel_apart() {
        let all = tabs(&crowded_channel());
        assert_eq!(
            assert_some!(all.last()).title,
            "#proj-payments · Holds land with ORB-2108… (2)"
        );
        let labels = all.into_iter().map(|tab| tab.label).collect::<Vec<_>>();
        assert_eq!(
            labels,
            [
                "Jira",
                "Holds land with ORB-2108…",
                "#214",
                "Note",
                "PR 214",
                "Holds land with ORB-2108… (2)",
            ]
        );
    }

    #[test]
    fn linked_numbers_fall_back_to_every_pull_request_a_thread_names() {
        let mut thread = crowded_channel();
        thread
            .contexts
            .retain(|context| !matches!(context.context, Context::PullRequest(_)));
        let labels = tabs(&thread)
            .into_iter()
            .map(|tab| tab.label)
            .collect::<Vec<_>>();
        assert!(labels.contains(&"PR 122, 214".to_owned()), "{labels:?}");
    }

    fn keys(tabs: &[Tab]) -> Vec<&str> {
        tabs.iter().map(|tab| tab.key.as_str()).collect()
    }

    fn owned(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|&key| key.to_owned()).collect()
    }

    #[test]
    fn a_saved_order_holds_while_tabs_come_and_go() {
        let thread = fixture("Payment holds API");
        let default = tabs(&thread);
        let [jira, pr, slack, notes] = keys(&default)[..] else {
            panic!("expected four tabs: {default:?}");
        };

        let saved = move_tab(&owned(&keys(&default)), None, slack, Some(jira));
        assert_eq!(saved, [slack, jira, pr, notes]);
        assert_eq!(
            keys(&order_tabs(default.clone(), Some(&saved))),
            [slack, jira, pr, notes]
        );

        // The pull request leaves: the others keep their order and its place
        // is remembered for when it comes back.
        let without_pr = default
            .iter()
            .filter(|tab| tab.key != pr)
            .cloned()
            .collect::<Vec<_>>();
        let shown = order_tabs(without_pr, Some(&saved));
        assert_eq!(keys(&shown), [slack, jira, notes]);
        let saved = step_tab(&owned(&keys(&shown)), Some(&saved), notes, true);
        assert_eq!(saved, [slack, notes, jira, pr]);

        // A new tab goes after the ones the user placed
        let mut added = default.clone();
        let mut extra = assert_some!(added.first()).clone();
        "slack:C9/9.0".clone_into(&mut extra.key);
        added.push(extra);
        assert_eq!(
            keys(&order_tabs(added, Some(&saved))),
            [slack, notes, jira, pr, "slack:C9/9.0"]
        );
    }

    #[rstest]
    #[case::down_one(0, Some(1), [1, 0, 2])]
    #[case::up_one(2, Some(1), [0, 2, 1])]
    #[case::onto_itself(1, Some(1), [0, 1, 2])]
    #[case::to_the_end(0, None, [1, 2, 0])]
    fn a_dragged_tab_takes_the_place_of_the_one_under_it(
        #[case] moved: usize,
        #[case] target: Option<usize>,
        #[case] expected: [usize; 3],
    ) {
        let shown = owned(&["a", "b", "c"]);
        let key = assert_some!(shown.get(moved));
        let target = target.map(|index| assert_some!(shown.get(index)).as_str());
        let expected = expected
            .iter()
            .map(|&index| assert_some!(shown.get(index)).clone())
            .collect::<Vec<_>>();
        assert_eq!(move_tab(&shown, None, key, target), expected);
    }

    #[rstest]
    #[case::first_back(0, true, [0, 1, 2])]
    #[case::last_forward(2, false, [0, 1, 2])]
    #[case::middle_back(1, true, [1, 0, 2])]
    #[case::middle_forward(1, false, [0, 2, 1])]
    fn keyboard_moves_step_one_place_and_stop_at_the_ends(
        #[case] moved: usize,
        #[case] back: bool,
        #[case] expected: [usize; 3],
    ) {
        let shown = owned(&["a", "b", "c"]);
        let key = assert_some!(shown.get(moved));
        let expected = expected
            .iter()
            .map(|&index| assert_some!(shown.get(index)).clone())
            .collect::<Vec<_>>();
        assert_eq!(step_tab(&shown, None, key, back), expected);
    }

    fn with_ask(mut thread: Thread, at: Timestamp) -> Thread {
        thread.state = ThreadState::Inbox;
        if let Some(context) = thread.contexts.get_mut(2) {
            context.ask = Some(at);
        }
        thread
    }

    #[test]
    fn active_work_with_a_new_ask_stays_only_in_my_work() {
        let asked = with_ask(fixture("Payment holds API"), ts("2026-12-10T11:00:00Z"));
        let calm = fixture("Invoice PDF footer");
        let mut new = fixture("Payment holds API");
        new.id = ThreadId::for_ticket(&assert_some!(TicketKey::parse("ORB-9999")));
        new.title = "Export holds".to_owned();
        new.state = ThreadState::Todo;
        let groups = Groups::of(&[Arc::new(asked.clone()), Arc::new(calm), Arc::new(new)]);
        let titles = |group: &[Arc<Thread>]| -> Vec<String> {
            group.iter().map(|thread| thread.title.clone()).collect()
        };
        assert_eq!(titles(&groups.todo), ["Export holds"]);
        assert!(titles(&groups.inbox).contains(&"Payment holds API".to_owned()));
        assert!(asks(&asked), "it still shows that it asks something");

        let mut snoozed = asked;
        snoozed.state = ThreadState::Snoozed {
            until: ts("2026-12-11T09:00:00Z"),
        };
        assert!(!asks(&snoozed), "snoozed work does not ask");
    }

    #[rstest]
    #[case::to_do_ticket(
        ThreadState::Todo,
        StatusCategory::ToDo,
        false,
        Some(StartKind::Ticket { in_my_work: false })
    )]
    #[case::to_do_ticket_in_my_work(
        ThreadState::Inbox,
        StatusCategory::ToDo,
        false,
        Some(StartKind::Ticket { in_my_work: true })
    )]
    #[case::started_ticket_in_my_work(
        ThreadState::Inbox,
        StatusCategory::InProgress,
        false,
        Some(StartKind::TakeUp)
    )]
    #[case::someone_elses_to_do_ticket(
        ThreadState::Inbox,
        StatusCategory::ToDo,
        true,
        Some(StartKind::TakeUp)
    )]
    #[case::todo_without_a_to_do_ticket(
        ThreadState::Todo,
        StatusCategory::InProgress,
        false,
        Some(StartKind::Move)
    )]
    #[case::settled(
        ThreadState::Settled { at: ts("2026-12-10T11:30:00Z") },
        StatusCategory::ToDo,
        false,
        None
    )]
    fn start_says_what_it_will_do(
        #[case] state: ThreadState,
        #[case] category: StatusCategory,
        #[case] not_mine: bool,
        #[case] expected: Option<StartKind>,
    ) {
        let mut thread = with_ask(fixture("Payment holds API"), ts("2026-12-10T11:00:00Z"));
        thread.state = state;
        let Some(Context::Ticket(ticket)) = thread
            .contexts
            .first_mut()
            .map(|context| &mut context.context)
        else {
            panic!("expected a ticket context");
        };
        ticket.category = category;
        ticket.not_mine = not_mine;
        assert_eq!(start_kind(&thread), expected);
    }

    fn holds_ticket(thread: &mut Thread) -> &mut Ticket {
        let Some(Context::Ticket(ticket)) = thread.contexts.first_mut().map(|c| &mut c.context)
        else {
            panic!("expected the ticket first");
        };
        ticket
    }

    #[test]
    fn relations_list_the_parent_sub_tasks_then_blockers_first() {
        let mut thread = fixture("Payment holds API");
        let ticket = holds_ticket(&mut thread);
        ticket.relations.links.reverse();
        let rows = relation_rows(&ticket.relations)
            .into_iter()
            .map(|row| {
                let keys = row
                    .tickets
                    .iter()
                    .map(|other| other.key.to_string())
                    .collect::<Vec<_>>();
                (row.label, row.blocking, keys)
            })
            .collect::<Vec<_>>();
        let row = |label: &str, blocking: bool, keys: &[&str]| {
            (
                label.to_owned(),
                blocking,
                keys.iter().map(|&key| key.to_owned()).collect(),
            )
        };
        assert_eq!(
            rows,
            [
                row("Parent", false, &["ORB-2000"]),
                row("Sub-tasks", false, &["ORB-2109"]),
                row("Is blocked by", true, &["ORB-2111"]),
                row("Blocks", false, &["ORB-2120"]),
            ]
        );
    }

    #[rstest]
    #[case::open_blocker(StatusCategory::InProgress, Some("Is blocked by ORB-2111"))]
    #[case::done_blocker(StatusCategory::Done, None)]
    fn work_waiting_on_an_open_ticket_is_marked_blocked(
        #[case] category: StatusCategory,
        #[case] expected: Option<&str>,
    ) {
        let mut thread = fixture("Payment holds API");
        for link in &mut holds_ticket(&mut thread).relations.links {
            link.other.category = Some(category);
        }
        assert_eq!(thread_blocked_by(&thread).as_deref(), expected);
        let tabs = tabs(&thread);
        let blocked = tabs
            .iter()
            .map(|tab| tab.blocked.as_deref())
            .collect::<Vec<_>>();
        assert_eq!(blocked, [expected, None, None, None]);
    }

    fn link_type(name: &str, inward: &str, outward: &str) -> LinkType {
        LinkType {
            name: name.to_owned(),
            inward: inward.to_owned(),
            outward: outward.to_owned(),
        }
    }

    fn ops(key: &str) -> TicketKey {
        TicketKey::parse(key).unwrap()
    }

    #[test]
    fn link_choices_use_jira_wording_with_blockers_first() {
        let types = [
            link_type("Relates", "relates to", "relates to"),
            link_type("Blocks", "is blocked by", "blocks"),
            link_type("Cloners", "", ""),
        ];
        let labels = relation_choices(&types)
            .into_iter()
            .map(|choice| choice.label)
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            [
                "Is blocked by",
                "Blocks",
                "Relates to",
                "Cloners",
                "Child of",
                "Parent of"
            ]
        );
        assert_eq!(
            relation_choices(&types)[0].relation,
            NewRelation::Link {
                link_type: "Blocks".to_owned(),
                direction: LinkDirection::Inward,
            }
        );
    }

    #[test]
    fn link_form_validates_submits_and_recovers_from_failure() {
        let choices = relation_choices(&[link_type("Blocks", "is blocked by", "blocks")]);
        let mut form = LinkForm {
            choice: Some("outward:Blocks".to_owned()),
            input: "nope".to_owned(),
            ..LinkForm::default()
        };
        assert_eq!(form.submit(&ops("OPS-7"), &choices), None);
        assert_eq!(form.problem(), Some("NOPE is not a ticket key"));
        form.edit("ops-7".to_owned());
        assert_eq!(form.submit(&ops("OPS-7"), &choices), None);
        assert_eq!(form.problem(), Some("OPS-7 cannot be related to itself"));
        form.edit("ops-9".to_owned());
        assert_eq!(form.problem(), None);

        let sent = form.submit(&ops("OPS-7"), &choices);
        assert_eq!(
            sent,
            Some((
                NewRelation::Link {
                    link_type: "Blocks".to_owned(),
                    direction: LinkDirection::Outward,
                },
                ops("OPS-9")
            ))
        );
        assert!(form.sending());
        assert_eq!(form.submit(&ops("OPS-7"), &choices), None);
        form.edit("OPS-10".to_owned());
        assert_eq!(form.input, "ops-9");

        form.fail("Jira could not find it".to_owned());
        assert_eq!(form.problem(), Some("Jira could not find it"));
        assert_eq!(form.input, "ops-9");
        assert!(form.submit(&ops("OPS-7"), &choices).is_some());
    }

    #[test]
    fn the_first_choice_stands_until_one_is_picked() {
        let mut form = LinkForm::default();
        let before = relation_choices(&[]);
        assert_eq!(
            form.chosen(&before).map(|choice| choice.label.as_str()),
            Some("Child of")
        );
        form.choice = Some("parent".to_owned());
        let loaded = relation_choices(&[link_type("Blocks", "is blocked by", "blocks")]);
        assert_eq!(
            form.chosen(&loaded).map(|choice| choice.label.as_str()),
            Some("Parent of")
        );
    }

    #[test]
    fn the_open_tab_is_the_chosen_one_while_it_exists_else_the_most_actionable() {
        let mut thread = fixture("Payment holds API");
        let all = tabs(&thread);
        let pr_tab = assert_some!(all.get(1)).key.clone();
        assert_eq!(active_tab(&thread, &all, Some(&pr_tab), false), 1);
        assert_eq!(active_tab(&thread, &all, Some("pr:gone#1"), false), 0);

        // Without its one-click fixes, the ticket waits on others and the
        // pull request is the user's move.
        thread.actions.clear();
        if let Some(ticket) = thread.contexts.first_mut() {
            ticket.turn = Turn::Theirs;
        }
        assert_eq!(active_tab(&thread, &tabs(&thread), None, false), 1);
    }

    #[rstest]
    #[case::one_click_fix("Payment holds API", Some(("Move to In review", true)))]
    #[case::review("Retry failed webhook deliveries", Some(("Review #88", true)))]
    #[case::unanswered_slack("Can you check the EE VAT rounding case?", Some(("Reply to Anete", true)))]
    #[case::waiting("Bulk export endpoint", Some(("In review", false)))]
    #[case::unanswered_question("Analyse refund total drift", Some(("Waiting on a reply?", false)))]
    fn next_steps_name_the_users_move_or_what_is_awaited(
        #[case] title: &str,
        #[case] expected: Option<(&str, bool)>,
    ) {
        let step = next_step(&fixture(title), ts("2026-12-10T12:00:00Z"), &TimeZone::UTC);
        assert_eq!(
            step.as_ref().map(|step| (step.text.as_str(), step.mine)),
            expected
        );
    }

    #[rstest]
    #[case::timed(ts("2026-12-11T09:00:00Z"), "Until Fri 09:00")]
    #[case::indefinite(presets::INDEFINITE_UNTIL, "Until woken")]
    fn snoozed_items_say_until_when(#[case] until: Timestamp, #[case] expected: &str) {
        let mut thread = fixture("Dace, QA environment data");
        thread.state = ThreadState::Snoozed { until };
        let step = assert_some!(next_step(
            &thread,
            ts("2026-12-10T12:00:00Z"),
            &TimeZone::UTC
        ));
        assert_eq!((step.text.as_str(), step.mine), (expected, false));
    }

    #[rstest]
    #[case::reminder_set(
        ThreadState::Waiting,
        Some("2026-12-11T09:00:00Z"),
        "Remind Fri 09:00",
        false
    )]
    #[case::no_deadline(ThreadState::Waiting, None, "Waiting since Thu", false)]
    #[case::reminder_due(
        ThreadState::Inbox,
        Some("2026-12-10T11:00:00Z"),
        "No reply since Thu",
        true
    )]
    fn items_waiting_by_hand_say_when_they_come_back(
        #[case] state: ThreadState,
        #[case] remind_at: Option<&str>,
        #[case] expected: &str,
        #[case] mine: bool,
    ) {
        let mut thread = fixture("Dace, QA environment data");
        thread.state = state;
        thread.waiting = Some(Waiting {
            at: ts("2026-12-10T09:00:00Z"),
            remind_at: remind_at.map(ts),
        });
        let step = assert_some!(next_step(
            &thread,
            ts("2026-12-10T12:00:00Z"),
            &TimeZone::UTC
        ));
        assert_eq!(step.text, expected);
        assert_eq!(step.mine, mine);
    }

    #[rstest]
    #[case::ticket_key("orb-2108", true)]
    #[case::review_comment_author("Rihards", true)]
    #[case::message_text("sek accounts", true)]
    #[case::channel("proj-payments", true)]
    #[case::blank("  ", true)]
    #[case::elsewhere("KYC", false)]
    fn search_matches_titles_keys_people_and_text(#[case] query: &str, #[case] expected: bool) {
        assert_eq!(matches(&fixture("Payment holds API"), query), expected);
    }

    #[rstest]
    #[case::inline_code("*Changes to `api`*")]
    #[case::link("*<https://example.com/ORB-2184|ORB-2184>*")]
    #[case::stacked("*Summary*\n\n*Why*")]
    fn review_preview_includes_the_paragraph_after_headings(#[case] heading: &str) {
        let opening = format!("{heading}\n\nKeeps contacts on edits.");
        let blocks = mrkdwn::parse(&format!("{opening}\n\nMore details."));
        assert_eq!(review_preview(&blocks), Some(mrkdwn::parse(&opening)));
    }

    #[rstest]
    #[case::long_code_after_prose("Intro\n```\n1\n2\n3\n```\nClosing", Some("Intro"))]
    #[case::short_code_fits("Intro\n```\n1\n2\n```\nClosing", Some("Intro\n```\n1\n2\n```"))]
    #[case::whole_description_fits("Intro\n```\n1\n```\nClosing", None)]
    #[case::opens_with_long_code("```\n1\n2\n3\n4\n```\nClosing", Some("```\n1\n2\n3\n```"))]
    #[case::only_long_code("```\n1\n2\n3\n4\n```", Some("```\n1\n2\n3\n```"))]
    #[case::heading_over_code(
        "*Usage*\n\n```\n1\n2\n3\n```\nClosing",
        Some("*Usage*\n```\n1\n2\n3\n```")
    )]
    #[case::long_paragraph("1\n2\n3\n4", Some("1\n2\n3"))]
    #[case::opens_with_long_table(
        "| a |\n| --- |\n| 1 |\n| 2 |\n| 3 |\nClosing",
        Some("| a |\n| --- |\n| 1 |\n| 2 |")
    )]
    #[case::heading_over_long_table(
        "*Usage*\n\n| 1 |\n| 2 |\n| 3 |\n| 4 |",
        Some("*Usage*\n\n| 1 |\n| 2 |\n| 3 |")
    )]
    fn review_preview_counts_lines_of_code(#[case] text: &str, #[case] expected: Option<&str>) {
        assert_eq!(
            review_preview(&mrkdwn::parse(text)),
            expected.map(mrkdwn::parse)
        );
    }

    #[rstest]
    #[case::short("one\ntwo\n\nthree", None)]
    #[case::long_text(&"line\n".repeat(20), Some(6))]
    #[case::drops_a_trailing_gap("a\nb\nc\nd\ne\nf\n\ng\nh\ni\nj\nk\nl\nm", Some(6))]
    #[case::long_code_block(&format!("Intro\n```\n{}```", "x\n".repeat(30)), Some(1))]
    fn long_descriptions_fold_to_their_first_lines(
        #[case] text: &str,
        #[case] expected: Option<usize>,
    ) {
        assert_eq!(folded_len(&mrkdwn::parse(text)), expected);
    }

    #[rstest]
    #[case::display_name("by @Anete Bērziņa in", &[("by ", false), ("@Anete Bērziņa", true), (" in", false)])]
    #[case::login_any_case("@AneteB, see", &[("@AneteB", true), (", see", false)])]
    #[case::two_mentions("@aneteb and @Anete Bērziņa", &[("@aneteb", true), (" and ", false), ("@Anete Bērziņa", true)])]
    #[case::longer_login("@aneteb2 asked", &[("@aneteb2 asked", false)])]
    #[case::email("mail anete@aneteb.dev", &[("mail anete@aneteb.dev", false)])]
    #[case::someone_else("by @Pat Ozols", &[("by @Pat Ozols", false)])]
    fn mentions_of_the_user_are_split_out(#[case] text: &str, #[case] expected: &[(&str, bool)]) {
        let names = ["Anete Bērziņa".to_owned(), "aneteb".to_owned()];
        assert_eq!(mention_parts(text, &names), expected);
    }

    #[test]
    fn keys_prefer_the_ticket_then_the_pull_request() {
        assert_eq!(
            key(&fixture("Payment holds API")).as_deref(),
            Some("ORB-2108")
        );
        assert_eq!(
            key(&fixture("Retry failed webhook deliveries")).as_deref(),
            Some("#88")
        );
        assert_eq!(key(&fixture("Dace, QA environment data")), None);
    }

    #[test]
    fn replay_alternates_only_when_the_value_changes() {
        let mut replay = Replay::new(3_usize);
        let phases = [3, 4, 4, 5, 2, 2]
            .into_iter()
            .map(|count| replay.observe(count))
            .collect::<Vec<_>>();
        assert_eq!(
            phases,
            [
                Phase::Idle,
                Phase::A,
                Phase::A,
                Phase::B,
                Phase::A,
                Phase::A
            ]
        );
    }

    /// The engine keeps a channel conversation quiet until a mention, and
    /// lets any reply reopen a direct or group conversation.
    #[rstest]
    #[case::channel(ChannelKind::Channel, "Back when someone @mentions you there")]
    #[case::direct_message(ChannelKind::DirectMessage, "Back when someone writes there")]
    #[case::group(ChannelKind::Group, "Back when someone writes there")]
    fn a_done_slack_source_says_what_brings_it_back(
        #[case] kind: ChannelKind,
        #[case] returns: &str,
    ) {
        let slack = fixtures::builders::slack("proj-payments", kind, Vec::new(), None);
        assert_eq!(source_returns(&Context::Slack(slack)), Some(returns));
    }

    #[test]
    fn toast_expires_matching_serial_and_undoes_once() {
        let one = ThreadId::for_note(&NoteId("1".to_owned()));
        let two = ThreadId::for_note(&NoteId("2".to_owned()));
        let mut toast = Toast::default();
        let first = toast.show("Done with one".to_owned(), None, Undo::Item(one));
        let second = toast.show(
            "Done with two".to_owned(),
            Some(ITEM_RETURNS),
            Undo::Item(two.clone()),
        );
        toast.expire(first);
        assert!(toast.visible);
        assert_eq!(toast.text, "Done with two");
        assert_eq!(toast.returns, Some(ITEM_RETURNS));
        assert_eq!(toast.undo(), Some(Undo::Item(two)));
        assert_eq!(toast.undo(), None);

        let source = Undo::Source {
            context: "slack:C1:1.0".to_owned(),
            restores: None,
        };
        let third = toast.show("Snoozed until tomorrow".to_owned(), None, source);
        toast.expire(second);
        assert!(toast.visible);
        toast.expire(third);
        assert!(!toast.visible);
        assert_eq!(toast.text, "Snoozed until tomorrow");
        assert_eq!(toast.undo(), None);
    }

    #[test]
    fn row_icons_light_only_the_users_moves() {
        let icons = row_icons(&fixture("Invoice PDF footer"));
        let lit = icons
            .iter()
            .map(|icon| (icon.icon, icon.mine))
            .collect::<Vec<_>>();
        assert_eq!(
            lit,
            [(ContextIcon::Ticket, true), (ContextIcon::Merged, false)]
        );
    }

    #[test]
    fn groups_sort_each_section() {
        let threads = assert_some!(fixtures::threads(ts("2026-12-10T12:00:00Z")))
            .into_iter()
            .map(Arc::new)
            .collect::<Vec<_>>();
        let groups = Groups::of(&threads);
        let titles = |group: &[Arc<Thread>]| -> Vec<String> {
            group.iter().map(|thread| thread.title.clone()).collect()
        };
        assert_eq!(
            titles(&groups.snoozed),
            [
                "Dace, QA environment data",
                "Normalize stored phone numbers"
            ]
        );
        assert_eq!(
            titles(&groups.settled),
            [
                "Drop legacy hold flags",
                "Statement period dates",
                "What is the daily refund limit now?"
            ]
        );
        let ages = groups
            .inbox
            .iter()
            .map(|thread| thread.updated_at)
            .collect::<Vec<_>>();
        assert!(ages.is_sorted_by(|newer, older| newer >= older), "{ages:?}");
    }

    #[test]
    fn actions_attach_to_the_matching_context() {
        let thread = fixture("Payment holds API");
        let labels = thread
            .contexts
            .iter()
            .map(|context| context_action(&context.context, &thread.actions).map(action_label))
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            [
                Some("Move to In review".to_owned()),
                Some("Share for review".to_owned()),
                None,
                None
            ]
        );
        let other = fixture("Invoice PDF footer");
        let foreign = assert_some!(other.contexts.first());
        assert_eq!(context_action(&foreign.context, &thread.actions), None);
    }

    #[test]
    fn a_stack_share_replaces_each_members_own_share() {
        let thread = fixture("Hold expiry");
        let labels = thread
            .contexts
            .iter()
            .map(|context| context_action(&context.context, &thread.actions).map(action_label))
            .collect::<Vec<_>>();
        let stack = Some("Share stack (2)".to_owned());
        assert_eq!(labels, [None, stack.clone(), stack]);
    }

    fn source(
        name: &str,
        configured: bool,
        synced: Option<&str>,
        error: Option<&str>,
    ) -> SourceStatus {
        SourceStatus {
            name: name.to_owned(),
            configured,
            last_synced_at: synced.map(ts),
            last_error: error.map(ToOwned::to_owned),
        }
    }

    #[rstest]
    #[case::nothing_configured(vec![source("Jira", false, None, None)], false, None)]
    #[case::refresh_running(
        vec![source("Jira", true, Some("2026-12-10T11:00:00Z"), Some("timeout"))],
        true,
        Some("Syncing…")
    )]
    #[case::first_sync_pending(
        vec![source("Jira", true, None, None), source("GitHub", true, Some("2026-12-10T11:00:00Z"), None)],
        false,
        Some("Syncing…")
    )]
    #[case::failures_name_the_sources(
        vec![
            source("Jira", true, Some("2026-12-10T11:00:00Z"), Some("timeout")),
            source("GitHub", true, Some("2026-12-10T11:00:00Z"), Some("rate limited")),
            source("Slack", false, None, Some("stale")),
        ],
        false,
        Some("Jira, GitHub sync failed")
    )]
    #[case::oldest_sync(
        vec![
            source("Jira", true, Some("2026-12-10T11:55:00Z"), None),
            source("GitHub", true, Some("2026-12-10T11:00:00Z"), None),
            source("Slack", false, None, None),
        ],
        false,
        Some("Synced 1h ago")
    )]
    #[case::just_now(vec![source("Jira", true, Some("2026-12-10T11:59:40Z"), None)], false, Some("Synced just now"))]
    fn sync_label_summarizes_configured_sources(
        #[case] sources: Vec<SourceStatus>,
        #[case] syncing: bool,
        #[case] expected: Option<&str>,
    ) {
        assert_eq!(
            sync_label(&sources, syncing, ts("2026-12-10T12:00:00Z")).as_deref(),
            expected
        );
    }

    #[test]
    #[ignore = "manual performance benchmark"]
    fn benchmark_ui_view_200_threads() {
        fn measure<T>(label: &str, run: impl Fn() -> T) {
            for _ in 0..20 {
                black_box(run());
            }
            let samples = (0..500)
                .map(|_| {
                    let start = Instant::now();
                    let result = run();
                    let elapsed = start.elapsed();
                    black_box(result);
                    elapsed
                })
                .collect();
            bench::print_stats(label, samples);
        }
        let threads = bench::threads();
        let now = ts("2026-12-11T10:00:00Z");
        let query = assert_some!(SearchQuery::new("retry budget"));
        assert_eq!(Groups::of(&threads).inbox.len(), 50);
        println!("BENCHMARK_UI_VIEW_200_THREADS threads=200 inbox=50");
        measure("groups_of_200_ms", || Groups::of(&threads));
        measure("row_prep_50_ms", || {
            for thread in threads.iter().take(50) {
                black_box(key(thread));
                black_box(row_icons(thread));
                black_box(next_step(thread, now, &TimeZone::UTC));
                black_box(tabs(thread));
            }
        });
        measure("search_200_ms", || {
            threads
                .iter()
                .filter(|thread| query.matches(thread))
                .count()
        });
        measure("recent_activity_200_ms", || {
            navigator::recent_activity(&threads)
        });
    }

    /// `thread` with its context at `index` unread since `since`
    fn with_unread(mut thread: Thread, index: usize, since: &str) -> Thread {
        assert_some!(thread.contexts.get_mut(index)).unread = Some(ts(since));
        thread
    }

    #[test]
    fn an_item_and_its_tab_are_unread_while_one_context_is() {
        let thread = fixture("Payment holds API");
        assert!(!is_unread(&thread));
        assert!(tabs(&thread).iter().all(|tab| !tab.unread));

        let thread = with_unread(thread, 1, "2026-12-10T11:00:00Z");
        assert!(is_unread(&thread));
        let unread = tabs(&thread)
            .into_iter()
            .filter(|tab| tab.unread)
            .map(|tab| tab.contexts)
            .collect::<Vec<_>>();
        assert_eq!(unread, [vec![1]]);
    }

    #[test]
    fn notes_cannot_be_marked_read_or_unread() {
        let thread = fixture("Payment holds API");
        let keys = readable_keys(&thread, 0..thread.contexts.len());
        let notes = thread
            .contexts
            .iter()
            .filter(|context| matches!(context.context, Context::Note(_)))
            .count();
        assert!(notes > 0, "the fixture has a note");
        assert_eq!(keys.len(), thread.contexts.len() - notes);
        assert!(keys.iter().all(|key| !key.starts_with("note:")));
        let notes_tab = assert_some!(tabs(&thread).into_iter().find(|tab| tab.key == NOTES_TAB));
        assert_eq!(notes_tab.readable_keys(), Vec::<String>::new());
    }

    #[test]
    fn section_unread_counts_match_unread_items_per_section() {
        let threads = fixture_threads();
        let groups = Groups::of(&threads);
        assert_eq!(unread_count(&groups.todo), 0);
        assert_eq!(groups.section_unread(Section::Todo), 0);

        // One unread item in Todo and one elsewhere
        let in_todo = |thread: &Arc<Thread>| thread.state == ThreadState::Todo;
        let todo = assert_some!(threads.iter().position(in_todo));
        let other = assert_some!(threads.iter().position(|thread| !in_todo(thread)));
        let mut threads = threads;
        for index in [todo, other] {
            let unread = with_unread((*threads[index]).clone(), 0, "2026-12-10T11:00:00Z");
            threads[index] = Arc::new(unread);
        }
        let groups = Groups::of(&threads);
        assert_eq!(unread_count(&groups.todo), 1);
        for section in [
            Section::Inbox,
            Section::Todo,
            Section::Unread,
            Section::Reviews,
            Section::MyPrs,
        ] {
            assert_eq!(
                groups.section_unread(section),
                unread_count(groups.section(section)),
                "{section:?}"
            );
        }
    }

    #[rstest]
    #[case::not_approved(false, false, true)]
    #[case::approved(false, true, false)]
    #[case::requested_again(true, true, true)]
    fn pr_reviews_drops_a_pull_request_once_the_user_approves_it(
        #[case] requested: bool,
        #[case] approved_by_me: bool,
        #[case] listed: bool,
    ) {
        let mut thread = fixture("Template locale fallback");
        let Context::PullRequest(pr) = &mut thread.contexts[0].context else {
            panic!("expected a review");
        };
        pr.role = PrRole::Reviewer { requested };
        pr.approved_by_me = approved_by_me;
        let groups = Groups::of(&[Arc::new(thread)]);
        assert_eq!(groups.reviews.len(), usize::from(listed));
        assert_eq!(groups.waiting.len(), 1, "it still waits on its author");
    }

    #[test]
    fn a_tab_shown_briefly_is_not_read() {
        let hand = HandUnread::default();
        let mut dwell = Dwell::default();
        let first = dwell.show(vec!["slack:C1/1.0".to_owned()], &hand);
        let second = dwell.show(vec!["ticket:OPS-7".to_owned()], &hand);
        assert_eq!(
            dwell.due(first, &hand),
            None,
            "the user moved on before the wait ended"
        );
        assert_eq!(
            dwell.due(second, &hand),
            Some(vec!["ticket:OPS-7".to_owned()])
        );

        // New activity in the same tab starts the wait over
        let again = dwell.show(vec!["ticket:OPS-7".to_owned()], &hand);
        assert_eq!(dwell.due(second, &hand), None);
        assert_some!(dwell.due(again, &hand));
    }

    #[test]
    fn marking_a_shown_tab_unread_outlasts_the_wait() {
        let mut hand = HandUnread::default();
        hand.mark(&["slack:C1/1.0".to_owned()]);
        let mut dwell = Dwell::default();
        let keys = vec!["slack:C1/1.0".to_owned(), "ticket:OPS-7".to_owned()];
        let wait = dwell.show(keys, &hand);
        assert_eq!(
            dwell.due(wait, &hand),
            Some(vec!["slack:C1/1.0".to_owned(), "ticket:OPS-7".to_owned()]),
            "a mark from before the wait does not keep it unread"
        );

        hand.mark(&["ticket:OPS-7".to_owned()]);
        assert_eq!(
            dwell.due(wait, &hand),
            Some(vec!["slack:C1/1.0".to_owned()])
        );
    }

    #[rstest]
    #[case::never_read(None, None)]
    #[case::before_others_wrote(Some("2026-12-10T10:30:00Z"), Some(1))]
    #[case::after_the_first(Some("2026-12-10T11:00:00Z"), Some(3))]
    #[case::after_everything(Some("2026-12-10T12:00:00Z"), None)]
    fn the_new_divider_sits_above_the_first_message_others_wrote(
        #[case] since: Option<&str>,
        #[case] expected: Option<usize>,
    ) {
        let message = |from_me: bool, at: &str| Message {
            author: Person {
                id: if from_me { "me" } else { "pat" }.to_owned(),
                name: "Pat".to_owned(),
            },
            from_me,
            text: "Rollout plan?".to_owned(),
            at: ts(at),
            url: None,
            mentions_me: false,
            notice: None,
        };
        let messages = [
            message(true, "2026-12-10T10:00:00Z"),
            message(false, "2026-12-10T10:45:00Z"),
            message(true, "2026-12-10T11:30:00Z"),
            message(false, "2026-12-10T11:40:00Z"),
        ];
        assert_eq!(first_unread(&messages, since.map(ts)), expected);
    }

    #[test]
    fn jira_updates_are_neither_new_nor_the_message_to_reply_to() {
        let mut thread = fixture("Payment holds API");
        let slack = assert_some!(thread.contexts.iter_mut().find_map(|context| {
            match &mut context.context {
                Context::Slack(slack) => Some(slack),
                _ => None,
            }
        }));
        let at = ts("2026-12-10T11:00:00Z");
        let sent = |name: &str, notice: Option<JiraNotice>| Message {
            author: Person {
                id: name.to_lowercase(),
                name: name.to_owned(),
            },
            from_me: false,
            text: "Ann transitioned OPS-7 from Review ⟶ Done".to_owned(),
            at,
            url: None,
            mentions_me: false,
            notice,
        };
        let update = || sent("Jira", Some(JiraNotice::Update));
        slack.messages = vec![update(), sent("Pat", None), update()];
        assert_eq!(
            first_unread(&slack.messages, Some(Timestamp::UNIX_EPOCH)),
            Some(1)
        );
        assert_eq!(
            step(&Context::Slack(slack.clone()), Turn::New),
            "Reply to Pat"
        );
    }

    fn fixture_threads() -> Vec<Arc<Thread>> {
        assert_some!(fixtures::threads(ts("2026-12-10T12:00:00Z")))
            .into_iter()
            .map(Arc::new)
            .collect()
    }

    #[test]
    fn move_targets_leave_out_the_item_itself_and_settled_items() {
        let threads = fixture_threads();
        let from = threads[0].id.clone();

        let targets = move_targets(&threads, &from, "");

        assert_eq!(targets.len(), MOVE_TARGETS);
        assert!(targets.iter().all(|target| target.id != from));
        let settled = Groups::of(&threads).settled;
        assert!(
            move_targets(&threads, &from, "refund limit")
                .iter()
                .all(|target| settled.iter().all(|thread| thread.id != target.id))
        );
    }

    #[rstest]
    #[case::title_words("phone NUMBERS", &["Normalize stored phone numbers"])]
    #[case::ticket_key("orb-2108", &["Payment holds API"])]
    #[case::nothing("no such work", &[])]
    fn move_targets_match_every_word(#[case] query: &str, #[case] titles: &[&str]) {
        let threads = fixture_threads();
        let from = ThreadId::from_stored("none".to_owned());

        let found = move_targets(&threads, &from, query)
            .into_iter()
            .map(|target| target.title)
            .collect::<Vec<_>>();

        assert_eq!(found, titles);
    }

    #[rstest]
    #[case::blank("  ", Err("Enter a ticket key, such as OPS-123"))]
    #[case::not_a_key("ops 7", Err("OPS 7 is not a ticket key"))]
    #[case::lowercase(" ops-7 ", Ok("OPS-7"))]
    fn the_ticket_form_sends_only_keys(#[case] typed: &str, #[case] outcome: Result<&str, &str>) {
        let mut form = TicketForm::default();
        form.edit(typed.to_owned());

        let sent = form.submit();

        assert_eq!(
            sent.as_ref()
                .map(TicketKey::as_str)
                .ok_or_else(|| form.problem()),
            outcome.map_err(Some)
        );
        assert_eq!(form.input, typed);
        assert_eq!(form.sending(), outcome.is_ok());
        assert_eq!(form.submit(), None);
    }

    #[test]
    fn a_failed_add_keeps_the_key_until_it_is_edited() {
        let mut form = TicketForm::default();
        form.edit("OPS-7".to_owned());
        assert_some!(form.submit());

        form.fail("Jira did not return OPS-7".to_owned());

        assert_eq!(form.problem(), Some("Jira did not return OPS-7"));
        assert_eq!(form.input, "OPS-7");
        form.edit("OPS-8".to_owned());
        assert_eq!(form.problem(), None);
    }

    #[rstest]
    #[case::relates(&["Blocks", "relates"], true)]
    #[case::none(&["Blocks"], false)]
    fn added_tickets_link_only_where_relates_exists(#[case] names: &[&str], #[case] can: bool) {
        let types = names
            .iter()
            .map(|name| LinkType {
                name: (*name).to_owned(),
                inward: String::new(),
                outward: String::new(),
            })
            .collect::<Vec<_>>();
        assert_eq!(can_link_added(&types), can);
    }
}
