//! What the outline shows for a thread, kept apart from the components so it
//! can be tested without rendering.

use crate::{
    api::SourceStatus,
    domain::{
        Action, ChannelKind, Checks, Context, Message, PrRole, PrState, PullRequest,
        ReviewDecision, SlackThread, Thread, ThreadContext, ThreadId, ThreadState, Turn,
    },
    mrkdwn::Block,
    ui::time,
};
use jiff::{SignedDuration, Timestamp, tz::TimeZone};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::HashMap,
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
    let mut icons: Vec<(Discriminant<Context>, RowIcon)> = Vec::new();
    for ThreadContext { context, turn, .. } in &thread.contexts {
        let mine = *turn == Turn::Mine;
        let kind = discriminant(context);
        match icons.iter_mut().find(|(seen, _)| *seen == kind) {
            Some((_, icon)) if mine && !icon.mine => *icon = row_icon(context, mine),
            Some(_) => {}
            None => icons.push((kind, row_icon(context, mine))),
        }
    }
    icons.into_iter().map(|(_, icon)| icon).collect()
}

fn row_icon(context: &Context, mine: bool) -> RowIcon {
    RowIcon {
        icon: ContextIcon::for_context(context),
        mine,
        label: status(context),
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

/// What the user has seen of the Todo section, so new arrivals stand out. A
/// Todo thread that changed after the user last opened it is unopened and
/// gets a dot; the section's count shows those that also changed after the
/// user last opened the section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoSeen {
    /// Changes before this count as seen: the first launch
    since: Timestamp,
    /// When the user last opened the section
    section_opened: Timestamp,
    /// Threads the user opened, with the update they showed then
    #[serde(default)]
    threads: HashMap<ThreadId, Timestamp>,
}

impl TodoSeen {
    /// Counts everything up to `now` as seen.
    #[must_use]
    pub fn new(now: Timestamp) -> Self {
        Self {
            since: now,
            section_opened: now,
            threads: HashMap::new(),
        }
    }

    /// Whether `thread` changed after the user last opened it.
    #[must_use]
    pub fn is_unopened(&self, thread: &Thread) -> bool {
        let opened = self
            .threads
            .get(&thread.id)
            .map_or(self.since, |&opened| opened.max(self.since));
        thread.updated_at > opened
    }

    /// Whether `thread` is unopened and also changed after the user last
    /// opened the section.
    #[must_use]
    pub fn is_new(&self, thread: &Thread) -> bool {
        self.is_unopened(thread) && thread.updated_at > self.section_opened
    }

    pub const fn open_section(&mut self, now: Timestamp) {
        self.section_opened = now;
    }

    pub fn open_thread(&mut self, thread: &Thread) {
        self.threads.insert(thread.id.clone(), thread.updated_at);
    }

    /// Forgets opened threads that are no longer in `todo`.
    pub fn keep_only<'a>(&mut self, todo: impl IntoIterator<Item = &'a ThreadId>) {
        let todo: std::collections::HashSet<&ThreadId> = todo.into_iter().collect();
        self.threads.retain(|id, _| todo.contains(id));
    }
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
    /// Most recently updated first.
    pub todo: Vec<Arc<Thread>>,
    /// Most recently updated first.
    pub waiting: Vec<Arc<Thread>>,
    /// Soonest to wake first.
    pub snoozed: Vec<Arc<Thread>>,
    /// Most recently settled first.
    pub settled: Vec<Arc<Thread>>,
}

impl Groups {
    #[must_use]
    pub fn of(threads: &[Arc<Thread>]) -> Self {
        let mut groups = Self::default();
        for thread in threads {
            let group = match thread.state {
                ThreadState::Inbox => &mut groups.inbox,
                ThreadState::Todo => &mut groups.todo,
                ThreadState::Waiting => &mut groups.waiting,
                ThreadState::Snoozed { .. } => &mut groups.snoozed,
                ThreadState::Settled { .. } => &mut groups.settled,
            };
            group.push(Arc::clone(thread));
        }
        groups
            .inbox
            .sort_by_key(|thread| Reverse(thread.updated_at));
        groups.todo.sort_by_key(|thread| Reverse(thread.updated_at));
        groups
            .waiting
            .sort_by_key(|thread| Reverse(thread.updated_at));
        groups.snoozed.sort_by_key(|thread| mark_time(thread.state));
        groups
            .settled
            .sort_by_key(|thread| Reverse(mark_time(thread.state)));
        groups
    }
}

impl Groups {
    /// The threads of `section`.
    #[must_use]
    pub fn section(&self, section: Section) -> &[Arc<Thread>] {
        match section {
            Section::Inbox => &self.inbox,
            Section::Todo => &self.todo,
            Section::Waiting => &self.waiting,
            Section::Snoozed => &self.snoozed,
            Section::Settled => &self.settled,
        }
    }
}

const fn mark_time(state: ThreadState) -> Option<Timestamp> {
    match state {
        ThreadState::Snoozed { until: at } | ThreadState::Settled { at } => Some(at),
        ThreadState::Inbox | ThreadState::Todo | ThreadState::Waiting => None,
    }
}

/// Stable key for a context inside an expanded item.
#[must_use]
pub fn context_key(context: &Context) -> String {
    match context {
        Context::Ticket(ticket) => format!("ticket:{}", ticket.key),
        Context::PullRequest(pr) => format!("pr:{}#{}", pr.repo, pr.number),
        Context::Slack(slack) => format!("slack:{}/{}", slack.channel_id, slack.thread_ts),
        Context::Note(note) => format!("note:{}", note.id.0),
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
        _ => false,
    })
}

/// The button text of a one-click fix.
#[must_use]
pub fn action_label(action: &Action) -> String {
    match action {
        Action::TransitionTicket { to_status, .. } => format!("Move to {to_status}"),
        Action::ShareForReview { .. } => "Share for review".to_owned(),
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
/// is typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Section {
    #[default]
    Inbox,
    Todo,
    Waiting,
    Snoozed,
    Settled,
}

impl Section {
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Inbox => "My work",
            Self::Todo => "Todo",
            Self::Waiting => "Waiting",
            Self::Snoozed => "Snoozed",
            Self::Settled => "Settled",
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
    /// Nothing is left to do in it.
    pub done: bool,
    /// Indexes into the thread's contexts.
    pub contexts: Vec<usize>,
}

const NOTES_TAB: &str = "notes";

/// The tabs of an expanded work item, in thread order. Tabs that would share
/// a label name their repository, channel, or ticket instead.
#[must_use]
pub fn tabs(thread: &Thread) -> Vec<Tab> {
    let mut tabs: Vec<Tab> = Vec::new();
    for (index, ThreadContext { context, turn, .. }) in thread.contexts.iter().enumerate() {
        if matches!(context, Context::Note(_))
            && let Some(notes) = tabs.iter_mut().find(|tab| tab.key == NOTES_TAB)
        {
            notes.contexts.push(index);
            "Notes".clone_into(&mut notes.label);
            continue;
        }
        let (key, label) = match context {
            Context::Ticket(_) => (context_key(context), "Jira".to_owned()),
            Context::PullRequest(pr) => (context_key(context), format!("#{}", pr.number)),
            Context::Slack(_) => (context_key(context), "Slack".to_owned()),
            Context::Note(_) => (NOTES_TAB.to_owned(), "Note".to_owned()),
        };
        tabs.push(Tab {
            key,
            label,
            icon: ContextIcon::for_context(context),
            done: *turn == Turn::Done && !matches!(context, Context::Note(_)),
            contexts: vec![index],
        });
    }
    let labels: Vec<String> = tabs.iter().map(|tab| tab.label.clone()).collect();
    for tab in &mut tabs {
        let shared = labels.iter().filter(|label| **label == tab.label).count() > 1;
        let first = tab
            .contexts
            .first()
            .and_then(|&index| thread.contexts.get(index));
        if let (true, Some(first)) = (shared, first) {
            tab.label = long_label(&first.context);
        }
    }
    tabs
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
/// exists, else the most actionable one.
#[must_use]
pub fn active_tab(thread: &Thread, tabs: &[Tab], chosen: Option<&str>) -> usize {
    if let Some(index) = chosen.and_then(|key| tabs.iter().position(|tab| tab.key == key)) {
        return index;
    }
    let rank = |index: &usize| {
        let context = thread.contexts.get(*index)?;
        if context_action(&context.context, &thread.actions).is_some() {
            return Some(0_u8);
        }
        Some(match context.turn {
            Turn::Mine => 1,
            Turn::New => 2,
            Turn::Theirs => 3,
            Turn::Done => 4,
        })
    };
    tabs.iter()
        .enumerate()
        .min_by_key(|(_, tab)| {
            tab.contexts
                .iter()
                .filter_map(rank)
                .min()
                .unwrap_or(u8::MAX)
        })
        .map_or(0, |(index, _)| index)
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
    let lines = |block: &Block| match block {
        Block::Code(code) => code.lines().count().max(1),
        Block::Gap => 0,
        Block::Line(_) | Block::Quote(_) | Block::Item { .. } => 1,
    };
    if blocks.iter().map(lines).sum::<usize>() <= FOLD_AFTER_LINES {
        return None;
    }
    let mut shown = 0_usize;
    let mut count = 0_usize;
    for block in blocks {
        shown = shown.saturating_add(lines(block));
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
    let (Some(candidate), Some(after)) = (rest.get(..name.len()), rest.get(name.len()..)) else {
        return false;
    };
    let continues = after
        .chars()
        .next()
        .is_some_and(|next| next.is_alphanumeric() || matches!(next, '_' | '-'));
    !name.is_empty() && !continues && candidate.to_lowercase() == name.to_lowercase()
}

/// Where a context lives, for the line above its conversation.
#[must_use]
pub fn place(context: &Context) -> String {
    match context {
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
/// until when they are snoozed.
#[must_use]
pub fn next_step(thread: &Thread, now: Timestamp, zone: &TimeZone) -> Option<NextStep> {
    let muted = |text: String| Some(NextStep { text, mine: false });
    match thread.state {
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
    with_turn(Turn::Theirs).and_then(|context| muted(status(&context.context)))
}

fn step(context: &Context, turn: Turn) -> String {
    match context {
        Context::Ticket(ticket) if turn == Turn::New => format!("Start {}", ticket.key),
        Context::Ticket(ticket) => format!("Continue {}", ticket.key),
        Context::PullRequest(pr) => pull_request_step(pr),
        Context::Slack(slack) => unanswered(slack).last().map_or_else(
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

/// Whether `thread` mentions `query`, ignoring case, in its title, project,
/// keys, people, or text.
#[must_use]
pub fn matches(thread: &Thread, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    let found = |text: &str| text.to_lowercase().contains(&query);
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
                        || found(&ticket.summary)
                        || found(&ticket.discussion.description)
                        || in_messages(&ticket.discussion.comments)
                }
                Context::PullRequest(pr) => {
                    found(&format!("#{}", pr.number))
                        || found(&pr.repo)
                        || found(&pr.title)
                        || found(&pr.description)
                        || found(&pr.author.name)
                        || in_messages(&pr.unanswered)
                }
                Context::Slack(slack) => found(&slack.channel_name) || in_messages(&slack.messages),
                Context::Note(note) => found(&note.text),
            })
}

/// The outline's sync status: `Syncing…` while a refresh runs or a source
/// has not synced yet, the sources whose last sync failed, or the age of the
/// oldest sync. `None` when no source is configured.
#[must_use]
pub fn sync_label(sources: &[SourceStatus], syncing: bool, now: Timestamp) -> Option<String> {
    let configured: Vec<&SourceStatus> =
        sources.iter().filter(|source| source.configured).collect();
    if configured.is_empty() {
        return None;
    }
    if syncing {
        return Some("Syncing…".to_owned());
    }
    let failed: Vec<&str> = configured
        .iter()
        .filter(|source| source.last_error.is_some())
        .map(|source| source.name.as_str())
        .collect();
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

/// The Undo toast at the bottom of the window. A hidden toast keeps its text
/// so it can fade out with it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Toast {
    /// Counts toasts, so a timer started for an older one leaves a newer one up.
    pub serial: u64,
    pub text: String,
    /// The thread that Undo returns to the inbox.
    pub thread: Option<ThreadId>,
    pub visible: bool,
}

impl Toast {
    /// Shows `text` for `thread` and returns the serial to [`Self::expire`] it with.
    pub fn show(&mut self, text: String, thread: ThreadId) -> u64 {
        self.serial = self.serial.wrapping_add(1);
        self.text = text;
        self.thread = Some(thread);
        self.visible = true;
        self.serial
    }

    /// Hides the toast if it is still the one numbered `serial`.
    pub const fn expire(&mut self, serial: u64) {
        if self.serial == serial {
            self.visible = false;
        }
    }

    /// Hides the toast and returns the thread to undo, if it is showing.
    pub fn undo(&mut self) -> Option<ThreadId> {
        if !self.visible {
            return None;
        }
        self.visible = false;
        self.thread.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{NoteId, Person},
        fixtures,
    };
    use claims::{assert_ok, assert_some};
    use rstest::rstest;

    fn ts(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    fn fixture(title: &str) -> Thread {
        let threads = assert_some!(fixtures::threads(ts("2026-12-10T12:00:00Z")));
        assert_some!(threads.into_iter().find(|thread| thread.title == title))
    }

    #[test]
    fn slack_messages_after_the_last_reply_are_unanswered() {
        let thread = fixture("Which migration goes first on Friday?");
        let Some(Context::Slack(slack)) = thread.contexts.first().map(|c| &c.context) else {
            panic!("expected a Slack context");
        };
        assert_eq!(unanswered(slack), []);

        let thread = fixture("Can you check the EE VAT rounding case?");
        let Some(Context::Slack(slack)) = thread.contexts.first().map(|c| &c.context) else {
            panic!("expected a Slack context");
        };
        assert_eq!(unanswered(slack).len(), 2);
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
                })
                .collect(),
            ticket: None,
            skipped: 0,
        };
        let history = slack_history(&slack);
        assert_eq!(
            (history.earlier.len(), history.new.len(), history.fold),
            (earlier, new, fold)
        );
    }

    #[test]
    fn opening_the_section_clears_the_count_and_opening_a_thread_its_dot() {
        let mut thread = fixture("Which migration goes first on Friday?");
        thread.updated_at = ts("2026-12-10T12:00:00Z");
        let mut seen = TodoSeen::new(ts("2026-12-10T11:00:00Z"));
        assert!(seen.is_new(&thread) && seen.is_unopened(&thread));

        seen.open_section(ts("2026-12-10T12:10:00Z"));
        assert!(!seen.is_new(&thread), "the count clears");
        assert!(seen.is_unopened(&thread), "the dot stays");

        seen.open_thread(&thread);
        assert!(!seen.is_unopened(&thread));

        thread.updated_at = ts("2026-12-10T12:30:00Z");
        assert!(seen.is_new(&thread), "a later change counts again");

        seen.keep_only([]);
        thread.updated_at = ts("2026-12-10T10:00:00Z");
        assert!(
            !seen.is_unopened(&thread),
            "changes before the first launch count as seen"
        );
    }

    #[test]
    fn todo_seen_survives_a_round_trip_through_json() {
        let mut seen = TodoSeen::new(ts("2026-12-10T11:00:00Z"));
        seen.open_thread(&fixture("Which migration goes first on Friday?"));
        let json = assert_ok!(serde_json::to_string(&seen));
        assert_eq!(assert_ok!(serde_json::from_str::<TodoSeen>(&json)), seen);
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
        let messages: Vec<Message> = sent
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
            })
            .collect();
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
    fn the_open_tab_is_the_chosen_one_while_it_exists_else_the_most_actionable() {
        let mut thread = fixture("Payment holds API");
        let all = tabs(&thread);
        let pr_tab = assert_some!(all.get(1)).key.clone();
        assert_eq!(active_tab(&thread, &all, Some(&pr_tab)), 1);
        assert_eq!(active_tab(&thread, &all, Some("pr:gone#1")), 0);

        // Without its one-click fixes, the ticket waits on others and the
        // pull request is the user's move.
        thread.actions.clear();
        if let Some(ticket) = thread.contexts.first_mut() {
            ticket.turn = Turn::Theirs;
        }
        assert_eq!(active_tab(&thread, &tabs(&thread), None), 1);
    }

    #[rstest]
    #[case::one_click_fix("Payment holds API", Some(("Move to In review", true)))]
    #[case::review("Retry failed webhook deliveries", Some(("Review #88", true)))]
    #[case::unanswered_slack("Can you check the EE VAT rounding case?", Some(("Reply to Anete", true)))]
    #[case::waiting("Bulk export endpoint", Some(("In review", false)))]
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

    #[test]
    fn snoozed_items_say_until_when() {
        let step = assert_some!(next_step(
            &fixture("Dace, QA environment data"),
            ts("2026-12-10T12:00:00Z"),
            &TimeZone::UTC
        ));
        assert!(step.text.starts_with("Until ") && !step.mine, "{step:?}");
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
    #[case::short("one\ntwo\n\nthree", None)]
    #[case::long_text(&"line\n".repeat(20), Some(6))]
    #[case::drops_a_trailing_gap("a\nb\nc\nd\ne\nf\n\ng\nh\ni\nj\nk\nl\nm", Some(6))]
    #[case::long_code_block(&format!("Intro\n```\n{}```", "x\n".repeat(30)), Some(1))]
    fn long_descriptions_fold_to_their_first_lines(
        #[case] text: &str,
        #[case] expected: Option<usize>,
    ) {
        assert_eq!(folded_len(&crate::mrkdwn::parse(text)), expected);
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
        let phases: Vec<Phase> = [3, 4, 4, 5, 2, 2]
            .into_iter()
            .map(|count| replay.observe(count))
            .collect();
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

    #[test]
    fn an_older_toast_timer_leaves_a_newer_toast_up() {
        let mut toast = Toast::default();
        let first = toast.show(
            "Settled one".to_owned(),
            ThreadId::for_note(&NoteId("1".to_owned())),
        );
        let second = toast.show(
            "Settled two".to_owned(),
            ThreadId::for_note(&NoteId("2".to_owned())),
        );
        toast.expire(first);
        assert!(toast.visible);
        assert_eq!(toast.text, "Settled two");
        toast.expire(second);
        assert!(!toast.visible);
        assert_eq!(toast.text, "Settled two");
    }

    #[test]
    fn undo_returns_the_thread_once_and_not_after_expiry() {
        let thread = ThreadId::for_note(&NoteId("7".to_owned()));
        let mut toast = Toast::default();
        toast.show("Snoozed until tomorrow".to_owned(), thread.clone());
        assert_eq!(toast.undo(), Some(thread.clone()));
        assert_eq!(toast.undo(), None);

        let serial = toast.show("Snoozed until tomorrow".to_owned(), thread);
        toast.expire(serial);
        assert_eq!(toast.undo(), None);
    }

    #[test]
    fn row_icons_light_only_the_users_moves() {
        let icons = row_icons(&fixture("Invoice PDF footer"));
        let lit: Vec<(ContextIcon, bool)> =
            icons.iter().map(|icon| (icon.icon, icon.mine)).collect();
        assert_eq!(
            lit,
            [(ContextIcon::Ticket, true), (ContextIcon::Merged, false)]
        );
    }

    #[rstest]
    #[case::draft(PrState::Draft, PrRole::Author, "text-pr-draft")]
    #[case::open(PrState::Open, PrRole::Author, "text-pr-open")]
    #[case::open_review(PrState::Open, PrRole::Reviewer { requested: true }, "text-pr-open")]
    #[case::merged(PrState::Merged, PrRole::Author, "text-pr-merged")]
    #[case::closed(PrState::Closed, PrRole::Reviewer { requested: false }, "text-pr-closed")]
    fn pull_request_icons_take_the_color_of_their_state(
        #[case] state: PrState,
        #[case] role: PrRole,
        #[case] expected: &str,
    ) {
        let thread = fixture("Payment holds API");
        let mut context = assert_some!(thread.contexts.get(1)).context.clone();
        let Context::PullRequest(pr) = &mut context else {
            panic!("expected a pull request");
        };
        pr.state = state;
        pr.role = role;
        assert_eq!(ContextIcon::for_context(&context).app_class(), expected);
    }

    #[test]
    fn groups_sort_each_section() {
        let threads: Vec<Arc<Thread>> = assert_some!(fixtures::threads(ts("2026-12-10T12:00:00Z")))
            .into_iter()
            .map(Arc::new)
            .collect();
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
        let ages: Vec<Timestamp> = groups
            .inbox
            .iter()
            .map(|thread| thread.updated_at)
            .collect();
        assert!(ages.is_sorted_by(|newer, older| newer >= older), "{ages:?}");
    }

    #[test]
    fn actions_attach_to_the_matching_context() {
        let thread = fixture("Payment holds API");
        let labels: Vec<Option<String>> = thread
            .contexts
            .iter()
            .map(|context| context_action(&context.context, &thread.actions).map(action_label))
            .collect();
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
    fn context_keys_identify_every_context_in_a_thread_uniquely() {
        let thread = fixture("Payment holds API");
        let keys: Vec<String> = thread
            .contexts
            .iter()
            .map(|context| context_key(&context.context))
            .collect();
        let unique: std::collections::HashSet<&str> = keys.iter().map(String::as_str).collect();
        assert_eq!(unique.len(), keys.len());
        assert!(keys.iter().any(|key| key.starts_with("ticket:")));
        assert!(keys.iter().any(|key| key.starts_with("pr:")));
        assert!(keys.iter().any(|key| key.starts_with("slack:")));
        assert!(keys.iter().any(|key| key.starts_with("note:")));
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

    fn bench_threads_200() -> Vec<Arc<Thread>> {
        use crate::domain::{Person, Staging, StatusCategory, ThreadId, Ticket, TicketKey, Turn};

        let now = ts("2026-12-11T10:00:00Z");
        (1_u32..=200)
            .map(|idx| {
                let key = TicketKey::parse(&format!("OPS-{idx}")).expect("valid key");
                let at = assert_ok!(Timestamp::from_second(
                    now.as_second()
                        .saturating_sub(i64::from(idx).saturating_mul(60))
                ));
                let state = match idx % 4 {
                    0 => ThreadState::Inbox,
                    1 => ThreadState::Waiting,
                    2 => ThreadState::Snoozed {
                        until: assert_ok!(Timestamp::from_second(
                            now.as_second()
                                .saturating_add(i64::from(idx).saturating_mul(60))
                        )),
                    },
                    _ => ThreadState::Settled { at },
                };
                Arc::new(Thread {
                    id: ThreadId::for_ticket(&key),
                    title: format!("Harden background sync retry queue batch #{idx}"),
                    project: Some("backend-service".to_owned()),
                    contexts: vec![
                        ThreadContext {
                            context: Context::Ticket(Ticket {
                                key: key.clone(),
                                summary: format!("Summary #{idx}"),
                                status: "In Progress".to_owned(),
                                category: StatusCategory::InProgress,
                                url: format!("https://jira.example.test/browse/OPS-{idx}"),
                                updated_at: at,
                                discussion: crate::domain::Discussion::default(),
                            }),
                            turn: Turn::Mine,
                            manual: None,
                            ask: None,
                        },
                        ThreadContext {
                            context: Context::PullRequest(PullRequest {
                                repo: "acme/backend-service".to_owned(),
                                number: u64::from(idx),
                                title: format!("OPS-{idx}: Fix retry"),
                                url: format!(
                                    "https://github.example.test/acme/backend-service/pull/{idx}"
                                ),
                                description: String::new(),
                                author: Person {
                                    id: format!("dev-{idx}"),
                                    name: format!("Developer {idx}"),
                                },
                                role: PrRole::Author,
                                state: PrState::Open,
                                checks: Checks::Passing,
                                review: ReviewDecision::Pending,
                                unanswered: vec![Message {
                                    author: Person {
                                        id: "rev-1".to_owned(),
                                        name: "Reviewer".to_owned(),
                                    },
                                    from_me: false,
                                    text: "Looks good, one question on retry budget.".to_owned(),
                                    at,
                                    url: None,
                                    mentions_me: false,
                                }],
                                ticket: Some(key.clone()),
                                updated_at: at,
                                merged_at: None,
                                staging: Staging::Untracked,
                            }),
                            turn: Turn::Mine,
                            manual: None,
                            ask: None,
                        },
                    ],
                    state,
                    actions: vec![Action::TransitionTicket {
                        key,
                        to_status: "In review".to_owned(),
                    }],
                    automatic: Vec::new(),
                    updated_at: at,
                })
            })
            .collect()
    }

    #[test]
    #[ignore = "manual performance benchmark"]
    fn benchmark_ui_view_200_threads() {
        use std::time::{Duration, Instant};

        const ITERATIONS: usize = 500;
        let threads = bench_threads_200();
        let now = ts("2026-12-11T10:00:00Z");

        for _ in 0..20 {
            std::hint::black_box(Groups::of(&threads));
        }

        let mut groups_of = Vec::with_capacity(ITERATIONS);
        for _ in 0..ITERATIONS {
            let start = Instant::now();
            let g = Groups::of(&threads);
            groups_of.push(start.elapsed());
            assert_eq!(g.inbox.len(), 50);
            std::hint::black_box(g);
        }

        let mut row_prep_50 = Vec::with_capacity(ITERATIONS);
        for _ in 0..ITERATIONS {
            let start = Instant::now();
            for thread in threads.iter().take(50) {
                std::hint::black_box(key(thread));
                std::hint::black_box(row_icons(thread));
                std::hint::black_box(next_step(thread, now, &TimeZone::UTC));
                std::hint::black_box(tabs(thread));
            }
            row_prep_50.push(start.elapsed());
        }

        let print = |label: &str, mut samples: Vec<Duration>| {
            samples.sort_unstable();
            let count = u32::try_from(samples.len()).expect("fits u32");
            let total_ms: f64 = samples.iter().map(|d| d.as_secs_f64() * 1000.0).sum();
            let min_ms = samples[0].as_secs_f64() * 1000.0;
            let p50_ms = samples[samples.len() / 2].as_secs_f64() * 1000.0;
            let p95_ms = samples[samples.len().saturating_mul(95) / 100].as_secs_f64() * 1000.0;
            let mean_ms = total_ms / f64::from(count);
            println!("{label}: min={min_ms:.4} p50={p50_ms:.4} p95={p95_ms:.4} mean={mean_ms:.4}");
        };
        println!("BENCHMARK_UI_VIEW_200_THREADS threads=200 inbox=50");
        print("groups_of_200_ms", groups_of);
        print("row_prep_50_ms", row_prep_50);
    }
}
