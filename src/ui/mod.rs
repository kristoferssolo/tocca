//! The main screen: the user's work as an outline whose items expand in place.

// `#[component]` derives `Props`, which emits an empty enum for every
// component and trips this lint.
#![allow(clippy::empty_enums)]

mod attention;
mod detail;
mod icons;
mod navigator;
mod outline;
mod settings;
mod shortcuts;
mod sidebars;
mod snooze;
mod standup;
mod time;
mod title_bar;
mod view;

#[cfg(feature = "server")]
use crate::backend;
use crate::{
    api::{self, Inbox},
    domain::{Action, ContextStatus, NoteId, Thread, ThreadId, ThreadState},
    ui::{
        attention::selection::{AttentionState, use_attention_state},
        navigator::{Focus, Listing, Panels, RailView, Side},
        outline::{Outline, Shelves},
        settings::{SettingsSlot, SettingsState, use_settings_state},
        shortcuts::{ShortcutsState, keymap::Keymap, use_shortcuts, use_shortcuts_state},
        sidebars::{DrawerBackdrop, Navigator, Rail},
        snooze::presets::{self, SnoozePreset},
        standup::{Standup, StandupState, use_standup_state},
        title_bar::TitleBar,
        view::{Groups, HandUnread, Phase, Replay, SearchQuery, Section, Shelf, Toast, Undo},
    },
};
use dioxus::{core::spawn_forever, prelude::*};
use jiff::Timestamp;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    future::Future,
    rc::Rc,
    sync::Arc,
};

const FAVICON: Asset = asset!("/assets/favicon.ico");
const TAILWIND_CSS: Asset = asset!("/assets/tailwind.css");
const SIDEBAR_MOTION_JS: Asset = asset!("/assets/sidebar-motion.js");
const TOOLTIP_JS: Asset = asset!("/assets/tooltip.js");
const SPLIT_JS: Asset = asset!("/assets/split.js");

/// Webview `localStorage` keys for UI preferences that last across restarts.
const TAB_ORDER_KEY: &str = "tocca.tab-order";
const SHELVES_KEY: &str = "tocca.open-shelves";
const PINS_KEY: &str = "tocca.pins";
const PANELS_KEY: &str = "tocca.panels";
const PRESETS_KEY: &str = "tocca.snooze-presets";
const KEYMAP_KEY: &str = "tocca.keybindings";

/// Read preferences together but decode each separately so a malformed
/// entry cannot reset the others.
const LOAD_PREFS_SCRIPT: &str = "const prefs = {}; \
    for (const key of await dioxus.recv()) { \
        const value = localStorage.getItem(key); \
        if (value !== null) prefs[key] = value; \
    } return prefs;";

const SAVE_STORAGE_SCRIPT: &str = "const [key, value] = await dioxus.recv(); \
    localStorage.setItem(key, JSON.stringify(value)); return true;";

/// Sends `true` each time the window narrows past the width where the
/// sidebars stop fitting beside the outline, or widens past it again.
const WATCH_WIDTH_SCRIPT: &str = "const wide = window.matchMedia('(width >= 1180px)'); \
    wide.addEventListener('change', () => dioxus.send(true)); \
    await new Promise(() => {});";

/// Focuses the element whose id it receives once it renders.
const FOCUS_AFTER_RENDER_SCRIPT: &str = "const id = await dioxus.recv(); requestAnimationFrame(() => document.getElementById(id)?.focus()); return true;";

/// Scrolls the element whose id it receives into its scroller once it
/// renders. The block, `start` or `nearest`, comes next: `start` keeps a
/// shelf's heading in view, `nearest` scrolls only as far as an item needs.
const REVEAL_AFTER_RENDER_SCRIPT: &str = "const [id, block] = await dioxus.recv(); \
    const reveal = (tries) => { const element = document.getElementById(id); \
    if (element) element.scrollIntoView({ block }); \
    else if (tries > 0) requestAnimationFrame(() => reveal(tries - 1)); }; \
    requestAnimationFrame(() => reveal(10)); return true;";

/// Waits as long as the Undo toast stays up. A webview timer works on every
/// renderer, where a Rust timer would need a runtime per platform.
const TOAST_TIMER_SCRIPT: &str =
    "await new Promise((done) => setTimeout(done, 6000)); return true;";

#[component]
pub fn App() -> Element {
    let inbox = use_resource(api::inbox);
    rsx! {
        document::Link { rel: "icon", href: FAVICON }
        document::Stylesheet { href: TAILWIND_CSS }
        document::Script { src: SIDEBAR_MOTION_JS }
        document::Script { src: TOOLTIP_JS }
        document::Script { src: SPLIT_JS }
        match inbox() {
            None => rsx! {},
            Some(Ok(inbox)) => rsx! {
                Shell { inbox }
            },
            Some(Err(error)) => rsx! {
                p { class: "p-5", "Could not load the inbox: {error_message(&error)}" }
            },
        }
    }
}

/// A Start request for one item
#[derive(Debug, Clone, PartialEq, Eq)]
enum Starting {
    Pending,
    /// Nothing changed; the message says why, and Start can be tried again.
    Failed(String),
}

/// State shared by the outline's parts. The server owns the threads; every
/// change goes through a server function and comes back as a newer [`Inbox`].
///
/// Requests run on the root scope so that a row disappearing mid-request does
/// not cancel the change it asked for.
#[derive(Clone, Copy)]
struct AppState {
    inbox: Signal<Inbox>,
    /// [`Inbox::mention_names`], apart so messages ignore other inbox changes
    mention_names: Memo<Vec<String>>,
    /// [`Inbox::threads`], apart so sync-status-only updates reuse the same slice
    threads: Memo<Arc<[Arc<Thread>]>>,
    /// The inbox's threads by section
    groups: Memo<Groups>,
    /// The parsed search query, `None` when closed or blank
    active_query: Memo<Option<SearchQuery>>,
    /// The threads the outline lists, before the shelves
    outline_threads: Memo<Vec<Arc<Thread>>>,
    /// The ids of [`Self::outline_threads`]
    listed: Memo<HashSet<ThreadId>>,
    /// The items on screen, as [`navigator::visible_ids`] gives them
    visible: Memo<HashSet<ThreadId>>,
    /// Expanded items. Ids outlive syncs, so an item that leaves and comes
    /// back opens as it was.
    expanded: Signal<HashSet<ThreadId>>,
    /// The expanded items by when the user last worked in them, and the
    /// right sidebar's page
    focus: Signal<Focus>,
    /// Expanded items read while open, which an unread list keeps showing
    /// until they close or the list changes
    held: Signal<HashSet<ThreadId>>,
    /// Pinned items in pin order, `None` until they load from the webview's
    /// storage. They last across restarts.
    pins: Signal<Option<Vec<ThreadId>>>,
    /// The sidebars the user shows, `None` until they load from the
    /// webview's storage, when both show. They last across restarts.
    panels: Signal<Option<Panels>>,
    /// Whether the right sidebar shows beside the outline in PR reviews.
    /// Starts hidden and stays separate from [`Self::panels`].
    review_rail: Signal<bool>,
    /// The sidebar open over the outline in a narrow window
    drawer: Signal<Option<Side>>,
    /// The tab the user chose in each item, by [`view::Tab::key`]
    tabs: Signal<HashMap<ThreadId, String>>,
    /// The order the user gave each item's tabs, by [`view::Tab::key`]. It
    /// lasts across restarts.
    tab_orders: Signal<HashMap<ThreadId, Vec<String>>>,
    /// Start requests that are running or failed, by item
    starting: Signal<HashMap<ThreadId, Starting>>,
    /// The context whose status is being saved, by [`crate::domain::Context::key`]
    pending_status: Signal<Option<String>>,
    /// Long descriptions the user unfolded, by [`crate::domain::Context::key`]
    unfolded: Signal<HashSet<String>>,
    section: Signal<Section>,
    attention: AttentionState,
    /// The shelves the user opened, `None` until they load from the
    /// webview's storage. They last across restarts.
    shelves: Signal<Option<HashSet<Shelf>>>,
    /// How many Settled items the open shelf lists
    settled_shown: Signal<usize>,
    /// `Some` while the search bar is open
    query: Signal<Option<String>>,
    /// The new-note composer is open
    composing: Signal<bool>,
    /// The last failed request, cleared by the next one that succeeds
    notice: Signal<Option<String>>,
    /// A refresh the user asked for is running
    syncing: Signal<bool>,
    /// The action whose request is running
    pending_action: Signal<Option<Action>>,
    standup: StandupState,
    toast: Signal<Toast>,
    /// Show only unread work
    unread_only: Signal<bool>,
    /// The open right-click menu
    menu: Signal<Option<Menu>>,
    /// Contexts marked unread by hand, which pending dwell waits skip
    hand_unread: Signal<HandUnread>,
    /// The snooze menu's presets. They last across restarts.
    snooze_presets: Signal<Vec<SnoozePreset>>,
    /// The open snooze menu, by its element id
    snooze_menu: Signal<Option<String>>,
    /// The item the custom snooze dialog is open for, and whether it snoozes
    /// the item or sets its wait reminder
    custom_snooze: Signal<Option<(ThreadId, snooze::MenuKind)>>,
    /// The Settings screen
    settings: SettingsState,
    shortcuts: ShortcutsState,
}

/// A right-click menu on a work item or a tab
#[derive(Debug, Clone, PartialEq)]
struct Menu {
    /// Where it opened, in window coordinates
    x: f64,
    y: f64,
    /// The contexts it acts on, by [`crate::domain::Context::key`]
    contexts: Vec<String>,
    /// They are unread, so the menu offers Mark read
    unread: bool,
}

/// The most recently updated inbox item, expanded on startup.
fn initial_expanded(inbox: &Inbox) -> HashSet<ThreadId> {
    inbox
        .threads
        .iter()
        .filter(|thread| thread.state == ThreadState::Inbox)
        .max_by_key(|thread| thread.updated_at)
        .map(|thread| thread.id.clone())
        .into_iter()
        .collect()
}

/// The items on screen, as [`navigator::visible_ids`] gives them
fn use_visible(
    groups: Memo<Groups>,
    listed: Memo<HashSet<ThreadId>>,
    shelves: Signal<Option<HashSet<Shelf>>>,
    query: Signal<Option<String>>,
    settled_shown: Signal<usize>,
) -> Memo<HashSet<ThreadId>> {
    use_memo(move || {
        navigator::visible_ids(
            &groups.read(),
            &listed.read(),
            shelves.read().as_ref(),
            query.read().is_some(),
            settled_shown(),
        )
    })
}

/// Creates the shared state with the most recent inbox item expanded.
fn use_app_state(inbox: Inbox) -> AppState {
    let settings = use_settings_state(inbox.needs_config);
    let shortcuts = use_shortcuts_state();
    let expanded = use_signal(|| initial_expanded(&inbox));
    let focus = use_signal(|| Focus::new(expanded.peek().iter().cloned()));
    let held = use_signal(HashSet::new);
    let pins = use_signal(|| None);
    let panels = use_signal(|| None);
    let review_rail = use_signal(|| false);
    let drawer = use_signal(|| None);
    let inbox = use_signal(|| inbox);
    let mention_names = use_memo(move || inbox.read().mention_names.clone());
    // Two-stage memo: a refresh that only updates sync_states reuses the same
    // Arc<[Arc<Thread>]> pointer, skipping Groups::of and the re-render.
    let threads = use_memo(move || Arc::clone(&inbox.read().threads));
    let groups = use_memo(move || Groups::of(&threads.read()));
    let tabs = use_signal(HashMap::new);
    let tab_orders = use_signal(HashMap::new);
    let starting = use_signal(HashMap::new);
    let pending_status = use_signal(|| None);
    let unfolded = use_signal(HashSet::new);
    let section = use_signal(Section::default);
    let shelves = use_signal(|| None::<HashSet<Shelf>>);
    let settled_shown = use_signal(|| navigator::SETTLED_FIRST);
    let query = use_signal(|| None::<String>);
    let composing = use_signal(|| false);
    let notice = use_signal(|| None);
    let syncing = use_signal(|| false);
    let pending_action = use_signal(|| None);
    let standup = use_standup_state();
    let toast = use_signal(Toast::default);
    let unread_only = use_signal(|| false);
    let attention = use_attention_state(threads, unread_only);
    let active_query = use_memo(move || query.read().as_deref().and_then(SearchQuery::new));
    let outline_threads = use_memo(move || {
        let active_query = active_query.read();
        navigator::outline_threads(Listing {
            threads: &threads.read(),
            groups: &groups.read(),
            section: section(),
            query: active_query.as_ref(),
            unread_only: unread_only(),
            held: &held.read(),
        })
    });
    let listed = use_memo(move || {
        let items = outline_threads.read();
        items.iter().map(|thread| thread.id.clone()).collect()
    });
    let visible = use_visible(groups, listed, shelves, query, settled_shown);
    let menu = use_signal(|| None);
    let hand_unread = use_signal(HandUnread::default);
    let snooze_presets = use_signal(|| presets::DEFAULT_PRESETS.to_vec());
    let snooze_menu = use_signal(|| None);
    let custom_snooze = use_signal(|| None);
    use_context_provider(|| AppState {
        inbox,
        mention_names,
        threads,
        groups,
        active_query,
        outline_threads,
        listed,
        visible,
        expanded,
        focus,
        held,
        pins,
        panels,
        review_rail,
        drawer,
        tabs,
        tab_orders,
        starting,
        pending_status,
        unfolded,
        section,
        attention,
        shelves,
        settled_shown,
        query,
        composing,
        notice,
        syncing,
        pending_action,
        standup,
        toast,
        unread_only,
        menu,
        hand_unread,
        snooze_presets,
        snooze_menu,
        custom_snooze,
        settings,
        shortcuts,
    })
}

impl AppState {
    /// Expands or collapses an item. An expanded item becomes the one the
    /// user works in.
    fn toggle(mut self, id: &ThreadId) {
        let closed = {
            let mut expanded = self.expanded.write();
            expanded.remove(id) || !expanded.insert(id.clone())
        };
        if closed {
            self.focus.write().close(id);
            if self.held.peek().contains(id) {
                self.held.write().remove(id);
            }
        } else {
            self.activate(id.clone());
        }
    }

    /// Expands item `id` and makes it the one the user works in.
    fn open(mut self, id: ThreadId) {
        if !self.expanded.peek().contains(&id) {
            self.expanded.write().insert(id.clone());
        }
        self.activate(id);
    }

    /// Makes the expanded item `id` the one the user works in, which turns
    /// the right sidebar to its details when it was another one.
    fn activate(mut self, id: ThreadId) {
        if !self.expanded.peek().contains(&id) {
            return;
        }
        if self.attends() {
            self.turn_to_shelf(&id);
        }
        let visible = self.visible.peek();
        let shown = |open: &ThreadId| visible.contains(open);
        if self.focus.peek().activates(&id, shown) {
            self.focus.write().activate(id, shown);
        }
    }

    /// The item the user works in: the most recent expanded one on screen, or
    /// the selected request's. Reading it subscribes to what the screen shows.
    fn active(self) -> Option<ThreadId> {
        let visible = self.visible.read();
        let expanded = self.focus.read().active(|id| visible.contains(id)).cloned();
        if self.attends() {
            self.attended(expanded)
        } else {
            expanded
        }
    }

    fn show_rail(mut self, view: RailView) {
        self.focus.write().show(view);
    }

    /// Keeps the expanded item `id` in an unread list after it is read.
    fn hold(mut self, id: ThreadId) {
        if self.expanded.peek().contains(&id) && !self.held.peek().contains(&id) {
            self.held.write().insert(id);
        }
    }

    fn release_held(mut self) {
        if !self.held.peek().is_empty() {
            self.held.write().clear();
        }
    }

    fn toggle_unread_only(mut self) {
        self.release_held();
        self.refilter_requests();
        self.unread_only.toggle();
    }

    /// Whether the outline lists `thread` now, before the shelves.
    fn lists(self, thread: &Thread) -> bool {
        self.listed.peek().contains(&thread.id)
    }

    /// Shows item `id` open on tab `tab`, or the tab it shows, and makes it
    /// the one the user works in. The outline keeps its section and search
    /// while they list the item, so drafts in it stay; otherwise it moves to
    /// the item's section or opens its shelf. Nothing is sent anywhere.
    fn go_to(mut self, id: &ThreadId, tab: Option<String>) {
        let thread = self
            .inbox
            .peek()
            .threads
            .iter()
            .find(|thread| thread.id == *id)
            .cloned();
        let Some(thread) = thread else {
            return;
        };
        let route = navigator::route(
            &thread,
            self.lists(&thread),
            *self.section.peek(),
            self.query.peek().is_some(),
            *self.unread_only.peek(),
        );
        if route.close_search {
            self.set_query(None);
        }
        if let Some(section) = route.section {
            self.show(section);
        }
        if route.show_read {
            self.toggle_unread_only();
        }
        if let Some(shelf) = route.shelf {
            self.store_shelf(shelf, true);
        }
        // Settled lists a page at a time; list as many pages as reach it
        let settled_at = self
            .groups
            .peek()
            .settled
            .iter()
            .position(|settled| settled.id == *id);
        if let Some(index) = settled_at {
            let needed = navigator::settled_shown_for(index);
            if *self.settled_shown.peek() < needed {
                self.settled_shown.set(needed);
            }
        }
        if let Some(tab) = tab {
            self.choose_tab(id.clone(), tab);
        }
        self.open(id.clone());
        self.close_drawer();
        reveal(format!("item-{id}"), "nearest");
    }

    /// Pins or unpins item `id` and remembers the pins. Does nothing until
    /// the pins load, so an early click cannot drop the ones saved.
    fn toggle_pin(mut self, id: &ThreadId) {
        let stored: Vec<ThreadId> = {
            let mut pins = self.pins.write();
            let Some(pins) = pins.as_mut() else {
                return;
            };
            if let Some(index) = pins.iter().position(|pin| pin == id) {
                pins.remove(index);
            } else {
                pins.push(id.clone());
            }
            pins.clone()
        };
        save_storage(PINS_KEY, stored);
    }

    /// PR reviews is on screen. A search replaces it with its results.
    fn reviewing(self) -> bool {
        *self.section.read() == Section::Reviews && self.active_query.read().is_none()
    }

    /// Whether sidebar `side` shows beside the outline in a wide window. PR
    /// reviews hides the right sidebar by default, separate from the saved
    /// preference elsewhere.
    fn panel_shown(self, side: Side) -> bool {
        if side == Side::Right && self.reviewing() {
            return (self.review_rail)();
        }
        let panels = self.panels.read().unwrap_or_default();
        match side {
            Side::Left => panels.left,
            Side::Right => panels.right,
        }
    }

    /// Shows or hides the sidebar `side` beside the outline and remembers
    /// it. In PR reviews, the right sidebar toggles for the session without
    /// changing the saved preference elsewhere. Otherwise does nothing until
    /// the sidebars load.
    fn toggle_panel(mut self, side: Side) {
        if side == Side::Right && self.reviewing() {
            self.review_rail.toggle();
            return;
        }
        let Some(mut panels) = *self.panels.peek() else {
            return;
        };
        match side {
            Side::Left => panels.left = !panels.left,
            Side::Right => panels.right = !panels.right,
        }
        self.panels.set(Some(panels));
        save_storage(PANELS_KEY, panels);
    }

    /// Opens the sidebar `side` over the outline in a narrow window, or
    /// closes it when it is open.
    fn toggle_drawer(mut self, side: Side) {
        let open = *self.drawer.peek() == Some(side);
        self.drawer.set((!open).then_some(side));
    }

    /// Shows or hides the sidebar `side`: beside the outline in a `wide`
    /// window, and over it in a narrow one.
    fn press_panel(self, side: Side, wide: bool) {
        if wide {
            self.toggle_panel(side);
            return;
        }
        self.toggle_drawer(side);
        let open = *self.drawer.peek() == Some(side);
        shortcuts::focus(
            if open {
                side.closer_id()
            } else {
                side.opener_id()
            }
            .to_owned(),
        );
    }

    fn close_drawer(mut self) {
        if self.drawer.peek().is_some() {
            self.drawer.set(None);
        }
    }

    fn choose_tab(mut self, id: ThreadId, tab: String) {
        self.tabs.write().insert(id, tab);
    }

    /// Saves `order` as the tab order of item `id`.
    fn order_tabs(mut self, id: ThreadId, order: Vec<String>) {
        self.tab_orders.write().insert(id, order);
        let orders = self.tab_orders.peek().clone();
        save_storage(TAB_ORDER_KEY, orders);
    }

    /// Sets whose move a context is, or hands it back to tocca with `None`.
    fn set_status(mut self, context: String, status: Option<ContextStatus>) {
        if self.pending_status.peek().is_some() {
            return;
        }
        self.pending_status.set(Some(context.clone()));
        spawn_forever(async move {
            self.finish(api::set_context_status(context, status).await);
            self.pending_status.set(None);
        });
    }

    /// Marks the source `context` done and offers Undo under `text`, with
    /// what `returns` it. Undo `restores` the status the user had set there by
    /// hand, which may be all that asked.
    fn done_with(
        mut self,
        context: String,
        restores: Option<ContextStatus>,
        text: String,
        returns: Option<&'static str>,
    ) {
        if self.pending_status.peek().is_some() {
            return;
        }
        self.pending_status.set(Some(context.clone()));
        spawn_forever(async move {
            let request = api::set_context_status(context.clone(), Some(ContextStatus::Done));
            let done = self.finish(request.await);
            self.pending_status.set(None);
            if done {
                self.offer_undo(text, returns, Undo::Source { context, restores });
            }
        });
    }

    /// Takes up item `id`. A failure stays on the item until the next try.
    fn start(mut self, id: ThreadId) {
        let next = self.shortcuts.take_successor(&id);
        if self.starting.peek().get(&id) == Some(&Starting::Pending) {
            return;
        }
        self.starting.write().insert(id.clone(), Starting::Pending);
        spawn_forever(async move {
            match api::start(id.clone()).await {
                Ok(inbox) => {
                    self.starting.write().remove(&id);
                    self.finish(Ok(inbox));
                    if let Some(next) = next {
                        shortcuts::focus_successor(id, &next);
                    }
                }
                Err(error) => {
                    self.starting
                        .write()
                        .insert(id, Starting::Failed(error_message(&error)));
                }
            }
        });
    }

    /// Shows `section` and closes the search.
    fn show(mut self, section: Section) {
        if *self.section.peek() != section {
            self.release_held();
            self.section.set(section);
        }
        if self.query.peek().is_some() {
            self.set_query(None);
        }
    }

    fn shelf_open(self, which: Shelf) -> bool {
        self.shelves
            .peek()
            .as_ref()
            .is_some_and(|shelves| shelves.contains(&which))
    }

    fn toggle_shelf(self, which: Shelf) {
        self.set_shelf(which, !self.shelf_open(which));
    }

    /// Opens or closes shelf `which` from the bar. Search results list every
    /// section, so during a search it closes the search and opens the shelf.
    fn press_shelf(mut self, which: Shelf) {
        if self.query.peek().is_some() {
            self.toggle_search();
            self.set_shelf(which, true);
            return;
        }
        if which == Shelf::Settled && self.shelf_open(which) {
            self.settled_shown.set(navigator::SETTLED_FIRST);
        }
        self.toggle_shelf(which);
    }

    /// Opens or closes shelf `which` and remembers which are open. An opened
    /// shelf scrolls into view. Does nothing until the open shelves load, so
    /// an early click cannot drop the ones saved.
    fn set_shelf(self, which: Shelf, open: bool) {
        if self.store_shelf(which, open) && open {
            reveal(format!("shelf-{}", which.key()), "start");
        }
    }

    /// Opens or closes shelf `which` and remembers which are open, once the
    /// open shelves have loaded; returns whether they had.
    fn store_shelf(mut self, which: Shelf, open: bool) -> bool {
        if self.shelves.peek().is_none() {
            return false;
        }
        let stored = {
            let mut shelves = self.shelves.write();
            let shelves = shelves.get_or_insert_default();
            if open {
                shelves.insert(which);
            } else {
                shelves.remove(&which);
            }
            Shelf::ALL
                .into_iter()
                .filter(|shelf| shelves.contains(shelf))
                .collect::<Vec<_>>()
        };
        save_storage(SHELVES_KEY, stored);
        true
    }

    fn toggle_search(self) {
        let open = self.query.peek().is_some();
        self.set_query((!open).then(String::new));
    }

    /// Opens the search with `query`, or closes it with `None`. A change to
    /// what it finds moves away from an unread list, which then lets go of
    /// the items read while open.
    fn set_query(mut self, query: Option<String>) {
        let finds = |query: Option<&str>| query.and_then(SearchQuery::new);
        if finds(self.query.peek().as_deref()) != finds(query.as_deref()) {
            self.release_held();
        }
        self.query.set(query);
    }

    /// Marks each context in `seen` read through the activity the user saw
    /// in it, as [`view::unread_activity`] gives it
    fn mark_read(self, seen: Vec<(String, Option<Timestamp>)>) {
        if seen.is_empty() {
            return;
        }
        self.hold_seen(&seen);
        self.request(api::mark_read(seen));
    }

    /// Holds the open items with a context in `seen`, so an unread list
    /// keeps them while the user still reads them.
    fn hold_seen(self, seen: &[(String, Option<Timestamp>)]) {
        let touched = self
            .inbox
            .peek()
            .threads
            .iter()
            .filter(|thread| {
                thread.contexts.iter().any(|context| {
                    let key = context.context.key();
                    seen.iter().any(|(seen, _)| *seen == key)
                })
            })
            .map(|thread| thread.id.clone())
            .collect::<Vec<_>>();
        for id in touched {
            self.hold(id);
        }
    }

    /// Marks the contexts with `contexts` unread until the user reads them
    /// again
    fn mark_unread(mut self, contexts: Vec<String>) {
        if contexts.is_empty() {
            return;
        }
        self.hand_unread.write().mark(&contexts);
        self.request(api::mark_unread(contexts));
    }

    /// Marks every unread context read through what the user sees now
    fn mark_all_read(self) {
        let seen =
            view::unread_activity(self.inbox.peek().threads.iter().map(AsRef::as_ref), |_| {
                true
            });
        self.mark_read(seen);
    }

    /// Opens the right-click menu at `(x, y)` for the contexts `contexts`
    fn open_menu(mut self, x: f64, y: f64, contexts: Vec<String>, unread: bool) {
        if contexts.is_empty() {
            return;
        }
        self.menu.set(Some(Menu {
            x,
            y,
            contexts,
            unread,
        }));
    }

    fn close_menu(mut self) {
        if self.menu.peek().is_some() {
            self.menu.set(None);
        }
    }

    /// Shows `inbox` only when it is strictly newer than the current one: from
    /// a newer backend, or a newer revision of the same one
    fn receive(mut self, inbox: Inbox) {
        let newer = {
            let current = self.inbox.peek();
            (inbox.generation, inbox.revision) > (current.generation, current.revision)
        };
        if newer {
            self.keep_request(&inbox.threads);
            self.inbox.set(inbox);
        }
    }

    fn fail(mut self, error: &ServerFnError) {
        self.notice.set(Some(error_message(error)));
    }

    fn finish(mut self, result: Result<Inbox, ServerFnError>) -> bool {
        match result {
            Ok(inbox) => {
                if self.notice.peek().is_some() {
                    self.notice.set(None);
                }
                self.receive(inbox);
                true
            }
            Err(error) => {
                self.fail(&error);
                false
            }
        }
    }

    fn request(self, request: impl Future<Output = Result<Inbox, ServerFnError>> + 'static) {
        spawn_forever(async move {
            self.finish(request.await);
        });
    }

    fn refresh(mut self) {
        if self.syncing.replace(true) {
            return;
        }
        spawn_forever(async move {
            self.finish(api::refresh().await);
            self.syncing.set(false);
        });
    }

    fn settle(self, id: ThreadId) {
        let title = self
            .inbox
            .peek()
            .threads
            .iter()
            .find(|thread| thread.id == id)
            .map_or_else(|| "thread".to_owned(), |thread| thread.title.clone());
        let text = format!("Settled {title}");
        self.mark(api::settle(id.clone()), id, text, Some(view::ITEM_RETURNS));
    }

    /// Runs a snooze, wait, or settle request and offers Undo once it
    /// succeeds, with what `returns` the item.
    fn mark(
        self,
        request: impl Future<Output = Result<Inbox, ServerFnError>> + 'static,
        id: ThreadId,
        text: String,
        returns: Option<&'static str>,
    ) {
        let next = self.shortcuts.take_successor(&id);
        spawn_forever(async move {
            if !self.finish(request.await) {
                return;
            }
            if let Some(next) = next {
                shortcuts::focus_successor(id.clone(), &next);
            }
            self.offer_undo(text, returns, Undo::Item(id));
        });
    }

    /// Shows the Undo toast for as long as it stays up.
    fn offer_undo(mut self, text: String, returns: Option<&'static str>, undo: Undo) {
        let serial = self.toast.write().show(text, returns, undo);
        spawn_forever(async move {
            let _ = document::eval(TOAST_TIMER_SCRIPT).join::<bool>().await;
            self.toast.write().expire(serial);
        });
    }

    /// Takes back what the Undo toast offers: the item returns to the inbox,
    /// or the source to the status it had.
    fn undo(mut self) {
        let undo = self.toast.write().undo();
        match undo {
            Some(Undo::Item(id)) => self.reopen(id),
            Some(Undo::Source { context, restores }) => self.set_status(context, restores),
            None => {}
        }
    }

    fn reopen(self, id: ThreadId) {
        let next = self.shortcuts.take_successor(&id);
        spawn_forever(async move {
            let reopened = self.finish(api::clear_mark(id.clone()).await);
            if reopened && let Some(next) = next {
                shortcuts::focus_successor(id, &next);
            }
        });
    }

    fn perform(mut self, action: Action) {
        if self.pending_action.peek().is_some() {
            return;
        }
        self.pending_action.set(Some(action.clone()));
        spawn_forever(async move {
            self.finish(api::perform_action(action).await);
            self.pending_action.set(None);
        });
    }

    /// Moves the context `key` into the work item `target`, or into one of
    /// its own for `None`, and shows that work item open
    fn move_context(self, key: String, target: Option<ThreadId>) {
        let shown = target
            .clone()
            .unwrap_or_else(|| ThreadId::from_stored(key.clone()));
        spawn_forever(async move {
            if self.finish(api::move_context(key, target).await) {
                self.open(shown);
            }
        });
    }

    /// Takes back how the user placed the context `key`
    fn clear_placement(self, key: String) {
        self.request(api::clear_placement(key));
    }

    fn edit_note(self, id: NoteId, text: String) {
        self.request(api::edit_note(id, text));
    }

    fn delete_note(self, id: NoteId) {
        self.request(api::delete_note(id));
    }

    /// Attaches a note to `thread`, or starts a new thread with it and shows
    /// that thread expanded. `restore` gets the text back if saving fails.
    fn add_note(
        self,
        thread: Option<ThreadId>,
        text: String,
        restore: impl FnOnce(String) + 'static,
    ) {
        spawn_forever(async move {
            match api::add_note(thread.clone(), text.clone()).await {
                Ok(added) => {
                    self.finish(Ok(added.inbox));
                    if thread.is_none() {
                        let mut state = self;
                        state.composing.set(false);
                        state.show(Section::Inbox);
                        state.open(ThreadId::for_note(&added.note.id));
                    }
                }
                Err(error) => {
                    self.fail(&error);
                    restore(text);
                }
            }
        });
    }
}

/// Starts a webview script with its first message.
fn eval_with(script: &str, value: impl serde::Serialize) -> document::Eval {
    let eval = document::eval(script);
    let _ = eval.send(value);
    eval
}

/// Let the script finish even if the caller disappears in the next render.
fn send_eval(script: &'static str, value: impl serde::Serialize + 'static) {
    spawn_forever(async move {
        let _ = eval_with(script, value).join::<bool>().await;
    });
}

/// Saves `value` in the webview's `localStorage` under `key`.
fn save_storage(key: &'static str, value: impl serde::Serialize + 'static) {
    send_eval(SAVE_STORAGE_SCRIPT, (key, value));
}

/// Move focus only while the caller is still mounted.
fn focus_after_render(dom_id: impl AsRef<str> + 'static) {
    spawn(async move {
        let _ = eval_with(FOCUS_AFTER_RENDER_SCRIPT, dom_id.as_ref())
            .join::<bool>()
            .await;
    });
}

/// Scrolls the element with id `id` into view once it renders; `block` is
/// `start` or `nearest`, as [`REVEAL_AFTER_RENDER_SCRIPT`] takes it.
fn reveal(id: String, block: &'static str) {
    send_eval(REVEAL_AFTER_RENDER_SCRIPT, (id, block));
}

/// Which of two identical animation classes to show so that a change in
/// `value` replays the animation. See [`Phase`].
fn use_replay<T: PartialEq + Clone + 'static>(value: T) -> Phase {
    let initial = value.clone();
    let replay = use_hook(|| Rc::new(RefCell::new(Replay::new(initial))));
    replay.borrow_mut().observe(value)
}

/// The message of a server error, without the transport's prefix
fn error_message(error: &ServerFnError) -> String {
    match error {
        ServerFnError::ServerError { message, .. } => message.clone(),
        other => other.to_string(),
    }
}

fn preference<T: serde::de::DeserializeOwned>(
    prefs: &HashMap<String, String>,
    key: &str,
) -> Option<T> {
    serde_json::from_str(prefs.get(key)?).ok()
}

#[component]
fn Shell(inbox: Inbox) -> Element {
    let mut state = use_app_state(inbox);
    use_future(move || async move {
        let keys = [
            TAB_ORDER_KEY,
            SHELVES_KEY,
            PINS_KEY,
            PANELS_KEY,
            PRESETS_KEY,
            KEYMAP_KEY,
        ];
        let prefs = eval_with(LOAD_PREFS_SCRIPT, keys)
            .join::<HashMap<String, String>>()
            .await
            .unwrap_or_default();
        state
            .tab_orders
            .set(preference(&prefs, TAB_ORDER_KEY).unwrap_or_default());
        state
            .shelves
            .set(Some(preference(&prefs, SHELVES_KEY).unwrap_or_default()));
        let pins = preference(&prefs, PINS_KEY).unwrap_or_default();
        state.pins.set(Some(navigator::sanitize_pins(pins)));
        state
            .panels
            .set(Some(preference(&prefs, PANELS_KEY).unwrap_or_default()));
        if let Some(stored) = preference(&prefs, PRESETS_KEY) {
            state.snooze_presets.set(presets::sanitize(stored));
        }
        if let Some(stored) = preference(&prefs, KEYMAP_KEY) {
            state.shortcuts.load(Keymap::from_stored(&stored));
        }
    });
    // A drawer left open would come back over the outline the next time the
    // window narrows, so crossing the width closes it.
    use_future(move || async move {
        let mut watch = document::eval(WATCH_WIDTH_SCRIPT);
        while watch.recv::<bool>().await.is_ok() {
            state.close_drawer();
        }
    });
    use_shortcuts();
    // Live updates: in-process desktop waits directly on the sync service
    // watch channel with no 25-second timeout; remote clients long-poll.
    // Either way a restarted backend's inbox arrives at once.
    use_future(move || async move {
        #[cfg(feature = "server")]
        {
            let backends = backend::backends().await;
            loop {
                let (generation, since) = {
                    let inbox = state.inbox.peek();
                    (inbox.generation, inbox.revision)
                };
                state.receive(backends.next_change(generation, since).await);
            }
        }
        #[cfg(not(feature = "server"))]
        loop {
            let (generation, since) = {
                let inbox = state.inbox.peek();
                (inbox.generation, inbox.revision)
            };
            match api::wait_for_change(generation, since).await {
                Ok(Some(inbox)) => state.receive(inbox),
                Ok(None) => {}
                Err(error) => {
                    let mut notice = state.notice;
                    notice.set(Some(format!(
                        "Live updates stopped: {}",
                        error_message(&error)
                    )));
                    break;
                }
            }
        }
    });
    rsx! {
        div { class: "flex h-screen flex-col overflow-hidden bg-canvas text-[13px] leading-[1.45] text-text",
            if cfg!(all(feature = "desktop", target_os = "macos")) {
                TitleBar {}
            }
            Workspace {}
        }
    }
}

/// The outline between the sidebars, with the Settings screen over them
/// while it is open
#[component]
fn Workspace() -> Element {
    let state = use_context::<AppState>();
    // The inbox also waits while a save restarts the backend after Settings
    // closes, so no action reaches the backend being replaced.
    let covered = (state.settings.open)() || state.settings.busy();
    rsx! {
        div { class: "relative flex min-h-0 flex-1 flex-col",
            Desk { covered }
            SettingsSlot {}
        }
    }
}

/// The outline between the sidebars, inert while the Settings screen
/// `covered` it. It stays mounted, so it keeps its scroll position and
/// drafts, and stacks its menus, dialogs and drawers within itself, so none
/// shows over the settings.
#[component]
fn Desk(covered: bool) -> Element {
    let state = use_context::<AppState>();
    // An open drawer covers the outline, so nothing under it takes focus or
    // is read by the dwell.
    let under_drawer = state.drawer.read().is_some();
    rsx! {
        div {
            class: "isolate flex min-h-0 flex-1",
            "inert": covered.then_some("true"),
            Navigator {}
            div {
                class: "flex min-w-0 flex-1 flex-col",
                "inert": under_drawer.then_some("true"),
                main {
                    class: "min-h-0 flex-1 overflow-y-auto",
                    "data-motion-scroll": "",
                    Outline {}
                }
                Shelves {}
            }
            Rail {}
            DrawerBackdrop {}
        }
    }
}

#[cfg(test)]
mod tests;
