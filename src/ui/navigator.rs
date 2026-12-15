//! What the sidebars beside the outline show, kept apart from the components
//! so it can be tested without rendering: which item the user works in, where
//! an item lives in the outline, recent activity, and an item's details.

use crate::{
    domain::{
        Awaited, AwaitedKind, Checks, Context, Message, PrRole, PrState, PullRequest,
        ReviewDecision, Thread, ThreadId, ThreadState, Ticket,
    },
    mrkdwn,
    ui::{
        snooze::presets,
        time,
        view::{self, ContextIcon, Groups, SearchQuery, Section, Shelf},
    },
};
use jiff::{Timestamp, tz::TimeZone};
use serde::{Deserialize, Serialize};
use std::{cmp::Reverse, collections::HashSet, sync::Arc};

/// The page the right sidebar shows while an item is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RailView {
    #[default]
    Activity,
    Details,
}

/// The open items in the order the user last worked in them, and the page
/// the right sidebar shows. Opening or focusing another item turns the page
/// to its details; the user may turn back to activity while reading, and
/// that holds until they move to another item. Closing the active item hands
/// over to the one worked in before it, on the same page; closing the last
/// one goes back to activity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Focus {
    /// Most recent last
    recent: Vec<ThreadId>,
    view: RailView,
}

impl Focus {
    /// Starts with `open` as the active item, showing its details.
    #[must_use]
    pub fn new(open: impl IntoIterator<Item = ThreadId>) -> Self {
        let recent = open.into_iter().collect::<Vec<_>>();
        let view = if recent.is_empty() {
            RailView::Activity
        } else {
            RailView::Details
        };
        Self { recent, view }
    }

    /// Whether [`Self::activate`] with `id` and `visible` would change
    /// anything.
    #[must_use]
    pub fn activates(&self, id: &ThreadId, visible: impl Fn(&ThreadId) -> bool) -> bool {
        self.recent.last() != Some(id)
            || (self.view == RailView::Activity && self.active(visible) != Some(id))
    }

    /// Makes `id` the most recent item, showing its details unless it
    /// already was the active one among those `visible` accepts. Items open
    /// off screen do not count, so working in the item the sidebar already
    /// follows keeps the page the user chose.
    pub fn activate(&mut self, id: ThreadId, visible: impl Fn(&ThreadId) -> bool) {
        if self.active(visible) != Some(&id) {
            self.view = RailView::Details;
        }
        if self.recent.last() != Some(&id) {
            self.recent.retain(|open| *open != id);
            self.recent.push(id);
        }
    }

    /// Forgets the closed item `id`.
    pub fn close(&mut self, id: &ThreadId) {
        self.recent.retain(|open| open != id);
        if self.recent.is_empty() {
            self.view = RailView::Activity;
        }
    }

    pub const fn show(&mut self, view: RailView) {
        self.view = view;
    }

    /// The item the user works in: the most recent open one that `exists`
    /// accepts, so an item that a sync took away hands over to the one
    /// before it without changing what the user chose.
    pub fn active(&self, exists: impl Fn(&ThreadId) -> bool) -> Option<&ThreadId> {
        self.recent.iter().rev().find(|id| exists(id))
    }

    /// The page to show; activity when no item is active.
    #[must_use]
    pub const fn view(&self, has_active: bool) -> RailView {
        if has_active {
            self.view
        } else {
            RailView::Activity
        }
    }
}

/// The sidebars the user shows. They last across restarts; on a narrow
/// window both open on demand over the outline instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Panels {
    pub left: bool,
    pub right: bool,
}

impl Default for Panels {
    fn default() -> Self {
        Self {
            left: true,
            right: true,
        }
    }
}

/// A sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// What showing an item takes: the outline keeps its section and search
/// while they list the item, and otherwise moves to where it lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Route {
    pub close_search: bool,
    /// Switch to this section
    pub section: Option<Section>,
    /// Open this shelf
    pub shelf: Option<Shelf>,
    /// Stop showing only unread work
    pub show_read: bool,
}

/// How to show `thread`. `listed` says whether the outline lists it now, as
/// [`outline_threads`] gives them, under `section`, the open search, and the
/// unread filter.
#[must_use]
pub fn route(
    thread: &Thread,
    listed: bool,
    section: Section,
    searching: bool,
    unread_only: bool,
) -> Route {
    if listed {
        return Route::default();
    }
    let mut route = Route {
        close_search: searching,
        ..Route::default()
    };
    let home = match thread.state {
        ThreadState::Inbox => Section::Inbox,
        ThreadState::Todo => Section::Todo,
        ThreadState::Waiting => {
            route.shelf = Some(Shelf::Waiting);
            return route;
        }
        ThreadState::Snoozed { .. } => {
            route.shelf = Some(Shelf::Snoozed);
            return route;
        }
        ThreadState::Settled { .. } => {
            route.shelf = Some(Shelf::Settled);
            return route;
        }
    };
    if section != home {
        route.section = Some(home);
    }
    route.show_read = unread_only && !view::is_unread(thread);
    route
}

/// What the outline lists, before the shelves.
#[derive(Debug, Clone, Copy)]
pub struct Listing<'a> {
    pub threads: &'a [Arc<Thread>],
    pub groups: &'a Groups,
    pub section: Section,
    /// The open search's query, if it has one
    pub query: Option<&'a SearchQuery>,
    pub unread_only: bool,
    /// Items read while open in an unread list, which stay listed until
    /// they close or the list changes
    pub held: &'a HashSet<ThreadId>,
}

/// The threads the outline lists: search results while a query is typed,
/// else the section's threads, then only the unread ones when the unread
/// filter is on. An unread list keeps the items in `held`.
#[must_use]
pub fn outline_threads(listing: Listing<'_>) -> Vec<Arc<Thread>> {
    let Listing {
        threads,
        groups,
        section,
        query,
        unread_only,
        held,
    } = listing;
    let kept = |thread: &Thread| view::is_unread(thread) || held.contains(&thread.id);
    let newest_first = |keep: &dyn Fn(&Thread) -> bool| {
        let mut found = threads
            .iter()
            .filter(|thread| keep(thread))
            .cloned()
            .collect::<Vec<_>>();
        found.sort_by_key(|thread| Reverse(thread.updated_at));
        found
    };
    let mut shown: Vec<Arc<Thread>> = match query {
        Some(query) => newest_first(&|thread| query.matches(thread)),
        None if section == Section::Unread => newest_first(&kept),
        None => groups.section(section).to_vec(),
    };
    if unread_only {
        shown.retain(|thread| kept(thread));
    }
    shown
}

/// Settled items listed when the shelf opens, and how many more each Show
/// more adds, as t3code pages its Settled section
pub const SETTLED_FIRST: usize = 10;
pub const SETTLED_PAGE: usize = 25;

/// How many Settled items to list so that the one at `index` shows, keeping
/// whole pages
#[must_use]
pub const fn settled_shown_for(index: usize) -> usize {
    let past_first = index.saturating_sub(SETTLED_FIRST);
    if index < SETTLED_FIRST {
        return SETTLED_FIRST;
    }
    let pages = (past_first / SETTLED_PAGE).saturating_add(1);
    SETTLED_FIRST.saturating_add(pages.saturating_mul(SETTLED_PAGE))
}

/// The items shelf `which` lists: its own, except those the outline above
/// already lists, as Unread and the pull request sections may, so no item
/// shows twice.
#[must_use]
pub fn shelf_rows(groups: &Groups, which: Shelf, listed: &HashSet<ThreadId>) -> Vec<Arc<Thread>> {
    groups
        .shelf(which)
        .iter()
        .filter(|thread| !listed.contains(&thread.id))
        .cloned()
        .collect()
}

/// The ids of the items on screen: the `listed` ones, and those on the open
/// shelves unless the search hides them, the first `settled_shown` of
/// Settled. Only these can be the item the user works in, so an item left
/// open in another section, or on a closed shelf, does not take over the
/// right sidebar.
#[must_use]
pub fn visible_ids(
    groups: &Groups,
    listed: &HashSet<ThreadId>,
    shelves: Option<&HashSet<Shelf>>,
    searching: bool,
    settled_shown: usize,
) -> HashSet<ThreadId> {
    let mut ids = listed.clone();
    ids.extend(shelved_ids(
        groups,
        listed,
        shelves,
        searching,
        settled_shown,
    ));
    ids
}

/// The ids of the items on the open shelves in the order they show, as
/// [`visible_ids`] counts them.
#[must_use]
pub fn shelved_ids(
    groups: &Groups,
    listed: &HashSet<ThreadId>,
    shelves: Option<&HashSet<Shelf>>,
    searching: bool,
    settled_shown: usize,
) -> Vec<ThreadId> {
    let Some(shelves) = shelves.filter(|_| !searching) else {
        return Vec::new();
    };
    Shelf::ALL
        .into_iter()
        .filter(|shelf| shelves.contains(shelf))
        .flat_map(|shelf| {
            let limit = if shelf == Shelf::Settled {
                settled_shown
            } else {
                usize::MAX
            };
            groups
                .shelf(shelf)
                .iter()
                .filter(|thread| !listed.contains(&thread.id))
                .take(limit)
                .map(|thread| thread.id.clone())
        })
        .collect()
}

/// Keeps the first of each pinned id, in pin order.
#[must_use]
pub fn sanitize_pins(pins: Vec<ThreadId>) -> Vec<ThreadId> {
    let mut kept: Vec<ThreadId> = Vec::with_capacity(pins.len());
    for pin in pins {
        if !kept.contains(&pin) {
            kept.push(pin);
        }
    }
    kept
}

/// The pinned threads that the inbox still has, in pin order.
#[must_use]
pub fn pinned(pins: &[ThreadId], threads: &[Arc<Thread>]) -> Vec<Arc<Thread>> {
    pins.iter()
        .filter_map(|pin| threads.iter().find(|thread| thread.id == *pin))
        .cloned()
        .collect()
}

/// One line in the right sidebar that opens a tab of an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub thread: ThreadId,
    /// The [`view::Tab::key`] to open
    pub tab: String,
    pub icon: ContextIcon,
    pub title: String,
    pub detail: String,
    pub at: Option<Timestamp>,
    pub unread: bool,
}

/// Entries the activity page lists at most.
const ACTIVITY_LIMIT: usize = 12;

#[derive(Clone, Copy)]
enum ActivityEvent<'a> {
    Message(&'a Message),
    Review(&'a PullRequest),
    Merge(u64),
}

/// The sidebar shows only a few rows. Keep those in order, preserving
/// source order for ties, and format their text after selection.
fn keep_latest<T>(rows: &mut Vec<(Timestamp, T)>, limit: usize, at: Timestamp, value: T) {
    if rows.len() == limit {
        if rows.last().is_none_or(|(last, _)| at <= *last) {
            return;
        }
        rows.pop();
    }
    let position = rows.partition_point(|(other, _)| *other >= at);
    rows.insert(position, (at, value));
}

/// The latest activity in each context of `threads`, newest first: a
/// message from someone else, a review of the user's pull request with or
/// without comments, or a merge, at the time its source gives.
#[must_use]
pub fn recent_activity(threads: &[Arc<Thread>]) -> Vec<Entry> {
    let mut candidates = Vec::with_capacity(ACTIVITY_LIMIT);
    for thread in threads {
        for context in &thread.contexts {
            let Some((at, event)) = latest_event(&context.context) else {
                continue;
            };
            keep_latest(
                &mut candidates,
                ACTIVITY_LIMIT,
                at,
                (thread, context, event),
            );
        }
    }
    candidates
        .into_iter()
        .map(|(at, (thread, context, event))| Entry {
            thread: thread.id.clone(),
            tab: context.context.key(),
            icon: ContextIcon::for_context(&context.context),
            title: event_title(&context.context, event),
            detail: format!("{} · {}", thread.title, short_place(&context.context)),
            at: Some(at),
            unread: context.unread.is_some(),
        })
        .collect()
}

/// The latest event in `context`, without allocating strings until the top
/// entries are chosen.
fn latest_event(context: &Context) -> Option<(Timestamp, ActivityEvent<'_>)> {
    let message =
        latest_from_others(context).map(|message| (message.at, ActivityEvent::Message(message)));
    let Context::PullRequest(pr) = context else {
        return message;
    };
    let review = pr.reviewed_at.map(|at| (at, ActivityEvent::Review(pr)));
    let merge = pr.merged_at.map(|at| (at, ActivityEvent::Merge(pr.number)));
    [message, review, merge]
        .into_iter()
        .flatten()
        .max_by_key(|(at, _)| *at)
}

fn event_title(context: &Context, event: ActivityEvent<'_>) -> String {
    match event {
        ActivityEvent::Message(message) => activity_title(context, message),
        ActivityEvent::Review(pr) => match pr.review {
            ReviewDecision::Approved => format!("#{} approved", pr.number),
            ReviewDecision::ChangesRequested => format!("Changes requested on #{}", pr.number),
            ReviewDecision::Pending => format!("#{} reviewed", pr.number),
        },
        ActivityEvent::Merge(number) => format!("#{number} merged"),
    }
}

fn messages(context: &Context) -> &[Message] {
    match context {
        Context::Ticket(ticket) => &ticket.discussion.comments,
        Context::PullRequest(pr) => &pr.unanswered,
        Context::Slack(slack) => &slack.messages,
        Context::Note(_) => &[],
    }
}

fn latest_from_others(context: &Context) -> Option<&Message> {
    messages(context)
        .iter()
        .filter(|message| !message.from_me)
        .max_by_key(|message| message.at)
}

fn activity_title(context: &Context, message: &Message) -> String {
    let name = &message.author.name;
    if message.mentions_me {
        return format!("{name} mentioned you");
    }
    match context {
        Context::Slack(_) => format!("{name} replied"),
        _ => format!("{name} commented"),
    }
}

/// Where a context lives, in a few words: a ticket key, `repo#12`, or a
/// channel.
fn short_place(context: &Context) -> String {
    match context {
        Context::Ticket(ticket) => ticket.key.to_string(),
        Context::PullRequest(pr) => format!("{}#{}", view::repo_name(&pr.repo), pr.number),
        Context::Slack(_) | Context::Note(_) => view::place(context),
    }
}

/// Wake-ups the activity page lists at most.
const WAKE_UP_LIMIT: usize = 5;

/// A snoozed item and when it wakes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeUp {
    pub thread: ThreadId,
    pub title: String,
    pub when: String,
}

/// The snoozed items that wake soonest, leaving out those snoozed until
/// woken. `snoozed` is soonest first, as [`Groups::snoozed`] is.
#[must_use]
pub fn wake_ups(snoozed: &[Arc<Thread>], now: Timestamp, zone: &TimeZone) -> Vec<WakeUp> {
    snoozed
        .iter()
        .filter_map(|thread| match thread.state {
            ThreadState::Snoozed { until } if !presets::is_indefinite(until) => Some(WakeUp {
                thread: thread.id.clone(),
                title: thread.title.clone(),
                when: time::day(until, now, zone, true),
            }),
            _ => None,
        })
        .take(WAKE_UP_LIMIT)
        .collect()
}

/// How a detail reads: ordinary, good news, or a problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Ok,
    Problem,
    Mine,
}

/// A labelled value in the details.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fact {
    pub label: &'static str,
    pub value: String,
    pub tone: Tone,
}

/// Something that holds the item up: a ticket that blocks it and is not
/// done, or anything it waits on someone else for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocker {
    /// `None` when the item as a whole waits
    pub icon: Option<ContextIcon>,
    pub title: String,
    pub detail: String,
    pub opens: Opens,
}

/// What a click on a [`Blocker`] opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opens {
    /// The blocking ticket's own item
    Item(ThreadId),
    /// A tab of the item itself, by its [`view::Tab::key`]
    Tab(ThreadId, String),
    /// A page in the browser
    Page(String),
    Nothing,
}

/// One tab of the item, with what its source says about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Linked {
    pub entry: Entry,
    /// The tab the item shows
    pub current: bool,
    /// Review and checks, for a pull request
    pub facts: Vec<Fact>,
}

/// The right sidebar's details of an item. Empty lists are left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Details {
    pub facts: Vec<Fact>,
    pub blockers: Vec<Blocker>,
    pub linked: Vec<Linked>,
    pub replies: Vec<Entry>,
}

/// Replies the details list at most.
const REPLY_LIMIT: usize = 3;

/// The details of `thread`. `tabs` are its tabs in the order shown, and
/// `current` the key of the one shown; `has_thread` says which ids the
/// inbox has, so a blocker with its own item opens it.
#[must_use]
pub fn details(
    thread: &Thread,
    tabs: &[view::Tab],
    current: Option<&str>,
    has_thread: impl Fn(&ThreadId) -> bool,
    now: Timestamp,
    zone: &TimeZone,
) -> Details {
    Details {
        facts: facts(thread, now, zone),
        blockers: blockers(thread, has_thread, now, zone),
        linked: tabs
            .iter()
            .filter_map(|tab| linked(thread, tab, current == Some(tab.key.as_str())))
            .collect(),
        replies: replies(thread),
    }
}

fn facts(thread: &Thread, now: Timestamp, zone: &TimeZone) -> Vec<Fact> {
    let plain = |label, value: String| Fact {
        label,
        value,
        tone: Tone::Plain,
    };
    let section = match thread.state {
        ThreadState::Inbox => "My work".to_owned(),
        ThreadState::Todo => "Todo".to_owned(),
        ThreadState::Waiting => "Waiting".to_owned(),
        ThreadState::Snoozed { .. } => "Snoozed".to_owned(),
        ThreadState::Settled { .. } => "Settled".to_owned(),
    };
    let mut facts = vec![plain("Section", section)];
    if let Some(next) = view::next_step(thread, now, zone) {
        facts.push(Fact {
            label: "Next",
            value: next.text,
            tone: if next.mine { Tone::Mine } else { Tone::Plain },
        });
    }
    facts.push(plain(
        "Updated",
        format!("{} ago", time::age(thread.updated_at, now)),
    ));
    facts
}

/// The tickets that block `thread`, then what it waits on others for.
fn blockers(
    thread: &Thread,
    has_thread: impl Fn(&ThreadId) -> bool,
    now: Timestamp,
    zone: &TimeZone,
) -> Vec<Blocker> {
    let mut found: Vec<Blocker> = Vec::new();
    let tickets = thread
        .contexts
        .iter()
        .filter_map(|context| match &context.context {
            Context::Ticket(ticket) => Some(ticket),
            _ => None,
        });
    for link in tickets.flat_map(Ticket::unresolved_blockers) {
        let other = &link.other;
        if found.iter().any(|seen| seen.title == other.key.as_str()) {
            continue;
        }
        let own = ThreadId::for_ticket(&other.key);
        found.push(Blocker {
            icon: Some(ContextIcon::Ticket),
            title: other.key.to_string(),
            detail: match (other.summary.is_empty(), other.status.is_empty()) {
                (false, false) => format!("{} · {}", other.summary, other.status),
                (false, true) => other.summary.clone(),
                (true, _) => other.status.clone(),
            },
            opens: if own != thread.id && has_thread(&own) {
                Opens::Item(own)
            } else {
                Opens::Page(other.url.clone())
            },
        });
    }
    found.extend(
        thread
            .awaited()
            .iter()
            .map(|awaited| awaited_blocker(thread, awaited, now, zone)),
    );
    found
}

fn awaited_blocker(
    thread: &Thread,
    awaited: &Awaited<'_>,
    now: Timestamp,
    zone: &TimeZone,
) -> Blocker {
    let Some(context) = awaited.context else {
        return Blocker {
            icon: None,
            title: if awaited.kind == AwaitedKind::Reply {
                "Waiting for a reply".to_owned()
            } else {
                "Waiting on someone else".to_owned()
            },
            detail: thread.waiting.map_or_else(String::new, |waiting| {
                format!("Since {}", time::day(waiting.at, now, zone, false))
            }),
            opens: Opens::Nothing,
        };
    };
    Blocker {
        icon: Some(ContextIcon::for_context(context)),
        title: short_place(context),
        detail: match awaited.kind {
            AwaitedKind::Review => "Waiting for review".to_owned(),
            AwaitedKind::Reply => "Waiting for a reply".to_owned(),
            AwaitedKind::Move => view::status(context),
        },
        opens: Opens::Tab(thread.id.clone(), context.key()),
    }
}

fn linked(thread: &Thread, tab: &view::Tab, current: bool) -> Option<Linked> {
    let contexts = tab
        .contexts
        .iter()
        .filter_map(|&index| thread.contexts.get(index))
        .collect::<Vec<_>>();
    let first = contexts.first()?;
    let context = &first.context;
    let (title, detail, facts) = match context {
        Context::Ticket(ticket) => {
            let detail = if ticket.unavailable.is_some() || ticket.summary.is_empty() {
                ticket.status.clone()
            } else {
                format!("{} · {}", ticket.summary, ticket.status)
            };
            (ticket.key.to_string(), detail, Vec::new())
        }
        Context::PullRequest(pr) => (
            short_place(context),
            pr.title.clone(),
            pull_request_facts(pr.state, pr.role, pr.review, pr.checks),
        ),
        Context::Slack(_) => (short_place(context), view::status(context), Vec::new()),
        Context::Note(_) => {
            let count = contexts.len();
            let detail = if count == 1 {
                "1 note".to_owned()
            } else {
                format!("{count} notes")
            };
            ("Notes".to_owned(), detail, Vec::new())
        }
    };
    Some(Linked {
        entry: Entry {
            thread: thread.id.clone(),
            tab: tab.key.clone(),
            icon: tab.icon,
            title,
            detail,
            at: None,
            unread: tab.unread,
        },
        current,
        facts,
    })
}

fn pull_request_facts(
    state: PrState,
    role: PrRole,
    review: ReviewDecision,
    checks: Checks,
) -> Vec<Fact> {
    if matches!(state, PrState::Merged | PrState::Closed) {
        let value = if state == PrState::Merged {
            "Merged"
        } else {
            "Closed"
        };
        return vec![Fact {
            label: "State",
            value: value.to_owned(),
            tone: Tone::Plain,
        }];
    }
    let (value, tone) = match (role, review) {
        (PrRole::Reviewer { requested: true }, _) => ("Requested from you", Tone::Mine),
        (_, ReviewDecision::Approved) => ("Approved", Tone::Ok),
        (_, ReviewDecision::ChangesRequested) => ("Changes requested", Tone::Problem),
        (_, ReviewDecision::Pending) => ("Pending", Tone::Plain),
    };
    let mut facts = vec![Fact {
        label: "Review",
        value: value.to_owned(),
        tone,
    }];
    let checks = match checks {
        Checks::None => None,
        Checks::Pending => Some(("Running", Tone::Plain)),
        Checks::Passing => Some(("Passing", Tone::Ok)),
        Checks::Failing => Some(("Failing", Tone::Problem)),
    };
    if let Some((value, tone)) = checks {
        facts.push(Fact {
            label: "Checks",
            value: value.to_owned(),
            tone,
        });
    }
    facts
}

/// The latest messages from others in `thread`, newest first.
fn replies(thread: &Thread) -> Vec<Entry> {
    let mut candidates = Vec::with_capacity(REPLY_LIMIT);
    for context in &thread.contexts {
        for message in messages(&context.context) {
            if !message.from_me {
                keep_latest(&mut candidates, REPLY_LIMIT, message.at, (context, message));
            }
        }
    }
    candidates
        .into_iter()
        .map(|(at, (context, message))| Entry {
            thread: thread.id.clone(),
            tab: context.context.key(),
            icon: ContextIcon::for_context(&context.context),
            title: format!(
                "{} · {}",
                message.author.name,
                short_place(&context.context)
            ),
            detail: mrkdwn::plain(&message.text),
            at: Some(at),
            unread: !message.is_informational() && context.unread.is_some_and(|since| at > since),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{Context, Message, Person, ThreadContext},
        fixtures,
    };
    use claims::{assert_ok, assert_some};
    use rstest::rstest;

    fn ts(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    const NOW: &str = "2026-12-10T12:00:00Z";

    fn threads() -> Vec<Arc<Thread>> {
        assert_some!(fixtures::threads(ts(NOW)))
            .into_iter()
            .map(Arc::new)
            .collect()
    }

    fn by_title(threads: &[Arc<Thread>], title: &str) -> Arc<Thread> {
        Arc::clone(assert_some!(
            threads.iter().find(|thread| thread.title == title)
        ))
    }

    fn id(name: &str) -> ThreadId {
        ThreadId::from_stored(name.to_owned())
    }

    fn mark_unread(thread: &Thread) -> Arc<Thread> {
        let mut thread = thread.clone();
        if let Some(context) = thread.contexts.first_mut() {
            context.unread = Some(ts("2026-12-01T00:00:00Z"));
        }
        Arc::new(thread)
    }

    #[rstest]
    #[case::from_details(RailView::Details)]
    #[case::from_activity(RailView::Activity)]
    fn closing_the_active_item_hands_over_on_the_same_page(#[case] page: RailView) {
        let mut focus = Focus::new([id("a")]);
        focus.activate(id("b"), |_| true);
        focus.activate(id("c"), |_| true);
        focus.activate(id("b"), |_| true);
        focus.show(page);

        focus.close(&id("b"));
        assert_eq!(
            focus.active(|_| true),
            Some(&id("c")),
            "most recent open one"
        );
        assert_eq!(focus.view(true), page);

        focus.close(&id("c"));
        focus.close(&id("a"));
        assert_eq!(focus.active(|_| true), None);
        assert_eq!(focus.view(false), RailView::Activity);
        focus.activate(id("d"), |_| true);
        assert_eq!(focus.view(true), RailView::Details);
    }

    #[test]
    fn working_in_the_item_the_sidebar_follows_keeps_activity() {
        let mut focus = Focus::new([id("a")]);
        focus.activate(id("b"), |_| true);
        let visible = |id: &ThreadId| id.as_str() != "b";
        focus.show(RailView::Activity);
        assert_eq!(focus.active(visible), Some(&id("a")));
        assert_eq!(focus.view(true), RailView::Activity);
        focus.activate(id("a"), visible);
        assert_eq!(focus.view(true), RailView::Activity, "a already showed");
        assert_eq!(focus.active(|_| true), Some(&id("a")));

        focus.activate(id("c"), visible);
        assert_eq!(focus.view(true), RailView::Details);
    }

    #[test]
    fn unread_lists_keep_items_read_while_open_and_count_only_unread() {
        let threads = threads();
        let read = by_title(&threads, "Hold expiry");
        let unread = mark_unread(&by_title(&threads, "Payment holds API"));
        let all: Vec<Arc<Thread>> = vec![Arc::clone(&read), Arc::clone(&unread)];
        let groups = Groups::of(&all);
        let listing = |held: &HashSet<ThreadId>, section, unread_only| {
            outline_threads(Listing {
                threads: &all,
                groups: &groups,
                section,
                query: None,
                unread_only,
                held,
            })
            .iter()
            .map(|thread| thread.title.clone())
            .collect::<Vec<_>>()
        };
        let none = HashSet::new();
        assert_eq!(
            listing(&none, Section::Unread, false),
            ["Payment holds API"]
        );
        assert_eq!(groups.unread.len(), 1);

        let held = HashSet::from([read.id.clone()]);
        assert_eq!(
            listing(&held, Section::Unread, false),
            ["Payment holds API", "Hold expiry"]
        );
        assert_eq!(
            listing(&held, Section::Inbox, true),
            ["Payment holds API", "Hold expiry"]
        );
        assert_eq!(listing(&none, Section::Inbox, true), ["Payment holds API"]);
        assert_eq!(
            listing(&held, Section::Inbox, false).len(),
            2,
            "held items change only unread lists"
        );
    }

    #[test]
    fn pull_request_lists_hold_each_thread_once_and_skip_settled() {
        let threads = threads();
        let groups = Groups::of(&threads);
        let titles = |list: &[Arc<Thread>]| -> Vec<String> {
            list.iter().map(|thread| thread.title.clone()).collect()
        };
        // Hold expiry has two of the user's pull requests
        let mine = titles(&groups.my_prs);
        assert_eq!(
            mine.iter().filter(|title| *title == "Hold expiry").count(),
            1
        );
        assert!(mine.contains(&"Payment holds API".to_owned()), "{mine:?}");
        assert!(
            !mine.contains(&"Invoice footer".to_owned()),
            "merged: {mine:?}"
        );
        let reviews = titles(&groups.reviews);
        assert!(
            reviews.contains(&"Retry failed webhook deliveries".to_owned()),
            "{reviews:?}"
        );
        assert!(
            groups
                .reviews
                .iter()
                .all(|thread| !matches!(thread.state, ThreadState::Settled { .. }))
        );
    }

    #[rstest]
    #[case::listed("Payment holds API", true, Section::Unread, false, Route::default())]
    #[case::other_section("Payment holds API", false, Section::Todo, false, Route { section: Some(Section::Inbox), ..Route::default() })]
    #[case::filtered_out_as_read("Payment holds API", false, Section::Inbox, true, Route { show_read: true, ..Route::default() })]
    #[case::not_in_results("Payment holds API", false, Section::Inbox, false, Route { close_search: true, ..Route::default() })]
    #[case::on_a_shelf(
        "Bulk export endpoint",
        false,
        Section::Inbox,
        false,
        Route { close_search: true, shelf: Some(Shelf::Waiting), ..Route::default() }
    )]
    fn showing_an_item_moves_only_when_the_outline_does_not_list_it(
        #[case] title: &str,
        #[case] listed: bool,
        #[case] section: Section,
        #[case] unread_only: bool,
        #[case] expected: Route,
    ) {
        let threads = threads();
        let thread = by_title(&threads, title);
        let searching = expected.close_search;
        assert_eq!(
            route(&thread, listed, section, searching, unread_only),
            expected
        );
    }

    #[rstest]
    #[case::last_of_first_page(9, SETTLED_FIRST)]
    #[case::eleventh(10, 35)]
    #[case::last_of_second_page(34, 35)]
    #[case::third_page(35, 60)]
    fn settled_paging_reaches_the_item_in_whole_pages(
        #[case] index: usize,
        #[case] expected: usize,
    ) {
        assert_eq!(settled_shown_for(index), expected);
    }

    #[test]
    fn pins_keep_their_order_once_each_and_skip_gone_items() {
        let threads = threads();
        let first = by_title(&threads, "Hold expiry").id.clone();
        let second = by_title(&threads, "Payment holds API").id.clone();
        let pins = sanitize_pins(vec![
            first.clone(),
            second.clone(),
            first.clone(),
            id("ticket:GONE-1"),
        ]);
        assert_eq!(pins.len(), 3);
        let shown = pinned(&pins, &threads)
            .iter()
            .map(|thread| thread.id.clone())
            .collect::<Vec<_>>();
        assert_eq!(shown, [first, second]);
    }

    fn pr_thread(threads: &[Arc<Thread>]) -> Thread {
        (*by_title(threads, "Payment holds API")).clone()
    }

    fn with_pr(thread: &mut Thread, change: impl FnOnce(&mut crate::domain::PullRequest)) {
        for context in &mut thread.contexts {
            if let Context::PullRequest(pr) = &mut context.context {
                change(pr);
                return;
            }
        }
    }

    #[test]
    fn activity_counts_reviews_without_comments_and_merges_at_their_times() {
        let threads = threads();
        let mut thread = pr_thread(&threads);
        with_pr(&mut thread, |pr| {
            pr.unanswered.clear();
            pr.review = ReviewDecision::Approved;
            pr.reviewed_at = Some(ts("2026-12-10T11:30:00Z"));
        });
        let entries = recent_activity(&[Arc::new(thread.clone())]);
        let review = assert_some!(entries.iter().find(|entry| entry.title == "#214 approved"));
        assert_eq!(review.at, Some(ts("2026-12-10T11:30:00Z")));
        assert_eq!(review.tab, "pr:brightmoor/ledger-api#214");

        with_pr(&mut thread, |pr| {
            pr.merged_at = Some(ts("2026-12-10T11:45:00Z"));
        });
        let entries = recent_activity(&[Arc::new(thread)]);
        let titles = entries
            .iter()
            .map(|entry| entry.title.as_str())
            .collect::<Vec<_>>();
        assert!(titles.contains(&"#214 merged"), "{titles:?}");
        assert!(
            !titles.contains(&"#214 approved"),
            "one entry per context: {titles:?}"
        );
    }

    #[test]
    fn activity_lists_others_latest_message_per_context_newest_first() {
        let threads = threads();
        let entries = recent_activity(&threads);
        assert!(entries.len() <= ACTIVITY_LIMIT);
        assert!(entries.windows(2).all(|pair| pair[0].at >= pair[1].at));
        let rihards = assert_some!(
            entries
                .iter()
                .find(|entry| entry.title == "Rihards commented")
        );
        assert_eq!(rihards.detail, "Payment holds API · ledger-api#214");
        assert!(
            entries.iter().all(|entry| !entry.title.starts_with("Me ")),
            "the user's own messages are not activity"
        );
    }

    #[test]
    fn replies_keep_source_order_when_a_late_arrival_pushes_out_a_tie() {
        let mut thread = pr_thread(&threads());
        with_pr(&mut thread, |pr| {
            let comment = assert_some!(pr.unanswered.first()).clone();
            pr.unanswered = ["first", "second", "third", "newest"]
                .map(|text| Message {
                    text: text.to_owned(),
                    at: if text == "newest" {
                        ts(NOW)
                    } else {
                        ts("2026-12-10T11:59:00Z")
                    },
                    ..comment.clone()
                })
                .into();
        });
        let shown = replies(&thread)
            .into_iter()
            .map(|entry| entry.detail)
            .collect::<Vec<_>>();
        assert_eq!(shown, ["newest", "first", "second"]);
    }

    #[test]
    fn wake_ups_list_timed_snoozes_soonest_first() {
        let threads = threads();
        let groups = Groups::of(&threads);
        let wakes = wake_ups(&groups.snoozed, ts(NOW), &TimeZone::UTC);
        assert!((1..=WAKE_UP_LIMIT).contains(&wakes.len()), "{wakes:?}");
        let snoozed_titles = groups
            .snoozed
            .iter()
            .map(|thread| thread.title.as_str())
            .collect::<Vec<_>>();
        assert!(
            wakes
                .iter()
                .all(|wake| snoozed_titles.contains(&wake.title.as_str()))
        );
    }

    fn details_of(thread: &Thread, has: impl Fn(&ThreadId) -> bool) -> Details {
        let tabs = view::tabs(thread);
        let current = tabs.first().map(|tab| tab.key.clone());
        details(
            thread,
            &tabs,
            current.as_deref(),
            has,
            ts(NOW),
            &TimeZone::UTC,
        )
    }

    #[test]
    fn details_show_blockers_linked_work_with_review_state_and_replies() {
        let threads = threads();
        let thread = pr_thread(&threads);
        let details = details_of(&thread, |_| false);

        let blocker = assert_some!(details.blockers.first());
        assert_eq!(
            (blocker.title.as_str(), &blocker.opens),
            (
                "ORB-2111",
                &Opens::Page("https://brightmoor.jira.example/browse/ORB-2111".to_owned())
            )
        );
        assert_eq!(details.blockers.len(), 1, "only unresolved blockers");
        let opens_own = details_of(&thread, |id| id.as_str() == "ticket:ORB-2111");
        assert_eq!(
            assert_some!(opens_own.blockers.first()).opens,
            Opens::Item(id("ticket:ORB-2111"))
        );

        let tabs = details
            .linked
            .iter()
            .map(|link| link.entry.title.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            tabs,
            ["ORB-2108", "ledger-api#214", "#proj-payments", "Notes"]
        );
        assert!(assert_some!(details.linked.first()).current);
        let pr = assert_some!(details.linked.get(1));
        let facts = pr
            .facts
            .iter()
            .map(|fact| (fact.label, fact.value.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(facts, [("Review", "Pending"), ("Checks", "Passing")]);
        assert_eq!(assert_some!(details.linked.get(3)).facts, []);

        let replies = details
            .replies
            .iter()
            .map(|reply| reply.title.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            replies,
            [
                "Rihards · ledger-api#214",
                "Rihards · ledger-api#214",
                "Elza · #proj-payments"
            ]
        );
        let section = assert_some!(details.facts.first());
        assert_eq!(
            (section.label, section.value.as_str()),
            ("Section", "My work")
        );
    }

    #[rstest]
    #[case::question_asked("Analyse refund total drift", &[("Dace", "Waiting for a reply")])]
    #[case::waiting_by_hand("VAT rounding on credit notes", &[("#proj-invoicing", "Waiting for a reply")])]
    #[case::conversation_set_to_waiting("Which migration goes first on Friday?", &[("Rihards, Elza", "Waiting for a reply")])]
    #[case::reviewed_by_me("Template locale fallback", &[("notify-service#85", "Open, changes requested")])]
    #[case::not_shared_for_review_yet("Hold expiry", &[])]
    fn details_show_what_the_item_waits_on_others_for(
        #[case] title: &str,
        #[case] expected: &[(&str, &str)],
    ) {
        let threads = threads();
        let thread = assert_some!(threads.iter().find(|thread| thread.title == title));
        let blockers = details_of(thread, |_| false).blockers;
        let shown = blockers
            .iter()
            .map(|blocker| (blocker.title.as_str(), blocker.detail.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(shown, expected);
    }

    #[test]
    fn a_reply_after_the_read_mark_is_unread() {
        let threads = threads();
        let mut thread = pr_thread(&threads);
        let pr_index = assert_some!(
            thread
                .contexts
                .iter()
                .position(|context| matches!(context.context, Context::PullRequest(_)))
        );
        let context: &mut ThreadContext = assert_some!(thread.contexts.get_mut(pr_index));
        context.unread = Some(ts("2026-12-10T06:30:00Z"));
        if let Context::PullRequest(pr) = &mut context.context {
            pr.unanswered.push(Message {
                author: Person {
                    id: "dace".to_owned(),
                    name: "Dace".to_owned(),
                },
                from_me: false,
                text: "*Looks* good".to_owned(),
                at: ts("2026-12-10T11:00:00Z"),
                url: None,
                mentions_me: false,
                notice: None,
            });
        }
        let details = details_of(&thread, |_| false);
        let latest = assert_some!(details.replies.first());
        assert_eq!(latest.detail, "Looks good", "mrkdwn reads as plain text");
        assert!(latest.unread);
        assert!(details.replies.iter().skip(1).all(|reply| !reply.unread));
    }
}
