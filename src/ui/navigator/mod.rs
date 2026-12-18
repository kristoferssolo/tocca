//! What the sidebars beside the outline show, kept apart from the components
//! so it can be tested without rendering: which item the user works in, where
//! an item lives in the outline, recent activity, and an item's details.

mod activity;
mod details;

pub use crate::ui::navigator::{
    activity::{Entry, recent_activity, wake_ups},
    details::{Blocker, Details, Fact, Opens, Tone, details},
};
use crate::{
    domain::{Thread, ThreadId, ThreadState},
    ui::view::{self, Groups, SearchQuery, Section, Shelf},
};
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
    match query {
        Some(query) => {
            newest_first(&|thread| (!unread_only || kept(thread)) && query.matches(thread))
        }
        None if section == Section::Unread => newest_first(&kept),
        None if unread_only => groups
            .section(section)
            .iter()
            .filter(|thread| kept(thread))
            .cloned()
            .collect(),
        None => groups.section(section).to_vec(),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{Context, PullRequest},
        fixtures,
    };
    use claims::{assert_ok, assert_some};
    use jiff::Timestamp;
    use rstest::rstest;

    pub(super) fn ts(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    pub(super) const NOW: &str = "2026-12-10T12:00:00Z";

    pub(super) fn threads() -> Vec<Arc<Thread>> {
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

    pub(super) fn id(name: &str) -> ThreadId {
        ThreadId::from_stored(name.to_owned())
    }

    fn mark_unread(thread: &Thread) -> Arc<Thread> {
        let mut thread = thread.clone();
        if let Some(context) = thread.contexts.first_mut() {
            context.unread = Some(ts("2026-12-01T00:00:00Z"));
        }
        Arc::new(thread)
    }

    pub(super) fn pr_thread(threads: &[Arc<Thread>]) -> Thread {
        (*by_title(threads, "Payment holds API")).clone()
    }

    pub(super) fn with_pr(thread: &mut Thread, change: impl FnOnce(&mut PullRequest)) {
        for context in &mut thread.contexts {
            if let Context::PullRequest(pr) = &mut context.context {
                change(pr);
                return;
            }
        }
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
}
