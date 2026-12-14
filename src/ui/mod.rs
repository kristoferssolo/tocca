//! The main screen: the user's work as an outline whose items expand in place.

// `#[component]` derives `Props`, which emits an empty enum for every
// component and trips this lint.
#![allow(clippy::empty_enums)]

mod detail;
mod icons;
mod navigator;
mod outline;
mod settings;
mod sidebars;
mod snooze;
mod time;
mod title_bar;
mod view;

#[cfg(feature = "server")]
use crate::backend;
use crate::{
    api::{self, Inbox, StandupDraft},
    domain::{Action, ContextStatus, NoteId, Thread, ThreadId, ThreadState},
    ui::{
        navigator::{Focus, Listing, Panels, RailView, Side},
        outline::{Outline, Shelves},
        settings::{SettingsSlot, SettingsState, use_settings_state},
        sidebars::{DrawerBackdrop, Navigator, Rail},
        snooze::presets::{self, SnoozePreset},
        title_bar::TitleBar,
        view::{Groups, HandUnread, Phase, Replay, SearchQuery, Section, Shelf, Toast},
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

/// Where the webview keeps each item's tab order, by thread id.
const LOAD_TAB_ORDER_SCRIPT: &str =
    "return JSON.parse(localStorage.getItem('tocca.tab-order') ?? '{}');";
const SAVE_TAB_ORDER_SCRIPT: &str =
    "localStorage.setItem('tocca.tab-order', JSON.stringify(await dioxus.recv())); return true;";

/// Where the webview keeps the open [`Shelf`]s.
const LOAD_SHELVES_SCRIPT: &str =
    "return JSON.parse(localStorage.getItem('tocca.open-shelves') ?? '[]');";
const SAVE_SHELVES_SCRIPT: &str =
    "localStorage.setItem('tocca.open-shelves', JSON.stringify(await dioxus.recv())); return true;";

/// Where the webview keeps the pinned items, by thread id.
const LOAD_PINS_SCRIPT: &str = "return JSON.parse(localStorage.getItem('tocca.pins') ?? '[]');";
const SAVE_PINS_SCRIPT: &str =
    "localStorage.setItem('tocca.pins', JSON.stringify(await dioxus.recv())); return true;";

/// Where the webview keeps which sidebars show.
const LOAD_PANELS_SCRIPT: &str = "return JSON.parse(localStorage.getItem('tocca.panels'));";
const SAVE_PANELS_SCRIPT: &str =
    "localStorage.setItem('tocca.panels', JSON.stringify(await dioxus.recv())); return true;";

/// Sends `true` each time the window narrows past the width where the
/// sidebars stop fitting beside the outline, or widens past it again.
const WATCH_WIDTH_SCRIPT: &str = "const wide = window.matchMedia('(width >= 1180px)'); \
    wide.addEventListener('change', () => dioxus.send(true)); \
    await new Promise(() => {});";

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
    "await new Promise((done) => setTimeout(done, 4000)); return true;";

/// Tooltip and ARIA key shortcuts. A web build can run on either platform.
const SETTINGS_SHORTCUTS: (&str, &str) = if !cfg!(feature = "desktop") {
    ("Settings Ctrl+, or ⌘,", "Control+, Meta+,")
} else if cfg!(target_os = "macos") {
    ("Settings ⌘,", "Meta+,")
} else {
    ("Settings Ctrl+,", "Control+,")
};

const SETTINGS_SHORTCUT_SCRIPT: &str = "const shortcuts = (await dioxus.recv()).split(' '); \
    document.addEventListener('keydown', (event) => { \
    if (event.metaKey === event.ctrlKey || event.altKey || event.shiftKey) return; \
    if (shortcuts.includes((event.metaKey ? 'Meta+' : 'Control+') + event.key)) { \
    event.preventDefault(); dioxus.send(true); } }); \
    await new Promise(() => {});";

#[component]
pub fn App() -> Element {
    let inbox = use_resource(api::inbox);
    rsx! {
        document::Link { rel: "icon", href: FAVICON }
        document::Stylesheet { href: TAILWIND_CSS }
        document::Script { src: SIDEBAR_MOTION_JS }
        document::Script { src: TOOLTIP_JS }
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

/// The standup draft above the outline
#[derive(Debug, Clone, PartialEq, Eq)]
enum Standup {
    Closed,
    Drafting,
    Ready(StandupDraft),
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
    /// The inbox's threads by section
    groups: Memo<Groups>,
    /// The items the outline lists, as [`navigator::listed_ids`] gives them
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
    /// The sidebar open over the outline in a narrow window
    drawer: Signal<Option<Side>>,
    /// The tab the user chose in each item, by [`view::Tab::key`]
    tabs: Signal<HashMap<ThreadId, String>>,
    /// The order the user gave each item's tabs, by [`view::Tab::key`]. It
    /// lasts across restarts.
    tab_orders: Signal<HashMap<ThreadId, Vec<String>>>,
    /// Start requests that are running or failed, by item
    starting: Signal<HashMap<ThreadId, Starting>>,
    /// The context whose status is being saved, by [`view::context_key`]
    pending_status: Signal<Option<String>>,
    /// Long descriptions the user unfolded, by [`view::context_key`]
    unfolded: Signal<HashSet<String>>,
    section: Signal<Section>,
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
    standup: Signal<Standup>,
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
}

/// A right-click menu on a work item or a tab
#[derive(Debug, Clone, PartialEq)]
struct Menu {
    /// Where it opened, in window coordinates
    x: f64,
    y: f64,
    /// The contexts it acts on, by [`view::context_key`]
    contexts: Vec<String>,
    /// They are unread, so the menu offers Mark read
    unread: bool,
}

/// Creates the shared state with the most recent inbox item expanded.
fn use_app_state(inbox: Inbox) -> AppState {
    let settings = use_settings_state(inbox.needs_config);
    let expanded = use_signal(|| {
        inbox
            .threads
            .iter()
            .filter(|thread| thread.state == ThreadState::Inbox)
            .max_by_key(|thread| thread.updated_at)
            .map(|thread| thread.id.clone())
            .into_iter()
            .collect::<HashSet<_>>()
    });
    let focus = use_signal(|| Focus::new(expanded.peek().iter().cloned()));
    let held = use_signal(HashSet::new);
    let pins = use_signal(|| None);
    let panels = use_signal(|| None);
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
    let standup = use_signal(|| Standup::Closed);
    let toast = use_signal(Toast::default);
    let unread_only = use_signal(|| false);
    let listed = use_memo(move || {
        let search = query.read();
        navigator::listed_ids(Listing {
            threads: &threads.read(),
            groups: &groups.read(),
            section: section(),
            query: search.as_deref().and_then(SearchQuery::new).as_ref(),
            unread_only: unread_only(),
            held: &held.read(),
        })
    });
    let visible = use_memo(move || {
        navigator::visible_ids(
            &groups.read(),
            &listed.read(),
            shelves.read().as_ref(),
            query.read().is_some(),
            settled_shown(),
        )
    });
    let menu = use_signal(|| None);
    let hand_unread = use_signal(HandUnread::default);
    let snooze_presets = use_signal(|| presets::DEFAULT_PRESETS.to_vec());
    let snooze_menu = use_signal(|| None);
    let custom_snooze = use_signal(|| None);
    use_context_provider(|| AppState {
        inbox,
        mention_names,
        groups,
        listed,
        visible,
        expanded,
        focus,
        held,
        pins,
        panels,
        drawer,
        tabs,
        tab_orders,
        starting,
        pending_status,
        unfolded,
        section,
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
        let visible = self.visible.peek();
        let shown = |open: &ThreadId| visible.contains(open);
        if self.focus.peek().activates(&id, shown) {
            self.focus.write().activate(id, shown);
        }
    }

    /// The item the user works in: the most recent expanded one on screen.
    /// Reading it subscribes to what the screen shows.
    fn active(self) -> Option<ThreadId> {
        let visible = self.visible.read();
        self.focus.read().active(|id| visible.contains(id)).cloned()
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
        save(SAVE_PINS_SCRIPT, stored);
    }

    /// Shows or hides the sidebar `side` beside the outline and remembers
    /// it. Does nothing until the sidebars load.
    fn toggle_panel(mut self, side: Side) {
        let Some(mut panels) = *self.panels.peek() else {
            return;
        };
        match side {
            Side::Left => panels.left = !panels.left,
            Side::Right => panels.right = !panels.right,
        }
        self.panels.set(Some(panels));
        save(SAVE_PANELS_SCRIPT, panels);
    }

    /// Opens the sidebar `side` over the outline in a narrow window, or
    /// closes it when it is open.
    fn toggle_drawer(mut self, side: Side) {
        let open = *self.drawer.peek() == Some(side);
        self.drawer.set((!open).then_some(side));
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
        spawn_forever(async move {
            let eval = document::eval(SAVE_TAB_ORDER_SCRIPT);
            let _ = eval.send(orders);
            let _ = eval.join::<bool>().await;
        });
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

    /// Takes up item `id`. A failure stays on the item until the next try.
    fn start(mut self, id: ThreadId) {
        if self.starting.peek().get(&id) == Some(&Starting::Pending) {
            return;
        }
        self.starting.write().insert(id.clone(), Starting::Pending);
        spawn_forever(async move {
            match api::start(id.clone()).await {
                Ok(inbox) => {
                    self.starting.write().remove(&id);
                    self.finish(Ok(inbox));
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
        save(SAVE_SHELVES_SCRIPT, stored);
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
                    let key = view::context_key(&context.context);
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
        self.mark(api::settle(id.clone()), id, format!("Settled {title}"));
    }

    /// Runs a snooze or settle request and offers Undo once it succeeds.
    fn mark(
        mut self,
        request: impl Future<Output = Result<Inbox, ServerFnError>> + 'static,
        id: ThreadId,
        text: String,
    ) {
        spawn_forever(async move {
            if !self.finish(request.await) {
                return;
            }
            let serial = self.toast.write().show(text, id);
            let _ = document::eval(TOAST_TIMER_SCRIPT).join::<bool>().await;
            self.toast.write().expire(serial);
        });
    }

    /// Returns the thread behind the Undo toast to the inbox.
    fn undo(mut self) {
        let thread = self.toast.write().undo();
        if let Some(id) = thread {
            self.reopen(id);
        }
    }

    fn reopen(self, id: ThreadId) {
        self.request(api::clear_mark(id));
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

    fn draft_standup(mut self) {
        if *self.standup.peek() == Standup::Drafting {
            return;
        }
        self.standup.set(Standup::Drafting);
        spawn_forever(async move {
            let result = api::draft_standup().await;
            // A draft closed while drafting stays closed.
            if *self.standup.peek() != Standup::Drafting {
                return;
            }
            match result {
                Ok(draft) => {
                    self.notice.set(None);
                    self.standup.set(Standup::Ready(draft));
                }
                Err(error) => {
                    self.fail(&error);
                    self.standup.set(Standup::Closed);
                }
            }
        });
    }
}

/// Saves `value` in the webview's storage with the script `script`.
fn save(script: &'static str, value: impl serde::Serialize + 'static) {
    spawn_forever(async move {
        let eval = document::eval(script);
        let _ = eval.send(value);
        let _ = eval.join::<bool>().await;
    });
}

/// Scrolls the element with id `id` into view once it renders; `block` is
/// `start` or `nearest`, as [`REVEAL_AFTER_RENDER_SCRIPT`] takes it.
fn reveal(id: String, block: &'static str) {
    spawn_forever(async move {
        let eval = document::eval(REVEAL_AFTER_RENDER_SCRIPT);
        let _ = eval.send((id, block));
        let _ = eval.join::<bool>().await;
    });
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

#[component]
fn Shell(inbox: Inbox) -> Element {
    let state = use_app_state(inbox);
    use_future(move || async move {
        let stored = document::eval(LOAD_TAB_ORDER_SCRIPT)
            .join::<HashMap<ThreadId, Vec<String>>>()
            .await
            .unwrap_or_default();
        let mut tab_orders = state.tab_orders;
        tab_orders.set(stored);
    });
    use_future(move || async move {
        let stored = document::eval(LOAD_SHELVES_SCRIPT)
            .join::<Vec<Shelf>>()
            .await
            .unwrap_or_default();
        let mut shelves = state.shelves;
        shelves.set(Some(stored.into_iter().collect()));
    });
    use_future(move || async move {
        let stored = document::eval(LOAD_PINS_SCRIPT)
            .join::<Vec<ThreadId>>()
            .await
            .unwrap_or_default();
        let mut pins = state.pins;
        pins.set(Some(navigator::sanitize_pins(stored)));
    });
    use_future(move || async move {
        let stored = document::eval(LOAD_PANELS_SCRIPT)
            .join::<Option<Panels>>()
            .await
            .ok()
            .flatten();
        let mut panels = state.panels;
        panels.set(Some(stored.unwrap_or_default()));
    });
    // A drawer left open would come back over the outline the next time the
    // window narrows, so crossing the width closes it.
    use_future(move || async move {
        let mut watch = document::eval(WATCH_WIDTH_SCRIPT);
        while watch.recv::<bool>().await.is_ok() {
            state.close_drawer();
        }
    });
    use_future(move || async move {
        let stored = document::eval(snooze::LOAD_PRESETS_SCRIPT)
            .join::<Option<Vec<SnoozePreset>>>()
            .await
            .ok()
            .flatten();
        if let Some(stored) = stored {
            let mut snooze_presets = state.snooze_presets;
            snooze_presets.set(presets::sanitize(stored));
        }
    });
    use_future(move || async move {
        let mut eval = document::eval(SETTINGS_SHORTCUT_SCRIPT);
        let _ = eval.send(SETTINGS_SHORTCUTS.1);
        while eval.recv::<bool>().await.is_ok() {
            state.settings.show(None);
        }
    });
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
mod tests {
    use super::*;
    use crate::{
        api::SourceStatus,
        domain::{
            Checks, Context, Discussion, Message, Person, PrRole, PrState, PullRequest, Relations,
            ReviewDecision, Staging, StatusCategory, Thread, ThreadContext, Ticket, TicketKey,
            Turn,
        },
    };
    use claims::assert_ok;
    use dioxus::core::{Mutation, Mutations};
    use jiff::SignedDuration;
    use rstest::rstest;
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    fn bench_threads(title_suffix: &str) -> Vec<Arc<Thread>> {
        let now: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
        (1_u32..=200)
            .map(|idx| {
                let key = TicketKey::parse(&format!("OPS-{idx}")).expect("valid key");
                let at = assert_ok!(now.checked_sub(SignedDuration::from_mins(i64::from(idx))));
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
                let title = if idx == 4 {
                    format!("Harden background sync retry queue {title_suffix} #{idx}")
                } else {
                    format!("Harden background sync retry queue #{idx}")
                };
                Arc::new(Thread {
                    id: ThreadId::for_ticket(&key),
                    title,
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
                                discussion: Discussion::default(),
                                relations: Relations::default(),
                                not_mine: false,
                                unavailable: None,
                            }),
                            turn: Turn::Mine,
                            manual: None,
                            ask: None,
                            placed: None,
                            unread: None,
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
                                reviewed_at: None,
                                ticket: Some(key.clone()),
                                updated_at: at,
                                merged_at: None,
                                head_branch: String::new(),
                                base_branch: String::new(),
                                staging: Staging::Untracked,
                            }),
                            turn: Turn::Mine,
                            manual: None,
                            ask: None,
                            placed: None,
                            unread: None,
                        },
                    ],
                    state,
                    actions: vec![Action::TransitionTicket {
                        key,
                        to_status: "In review".to_owned(),
                    }],
                    automatic: Vec::new(),
                    waiting: None,
                    asked: None,
                    updated_at: at,
                })
            })
            .collect()
    }

    fn bench_inbox(revision: u64, threads: Arc<[Arc<Thread>]>) -> Inbox {
        let now: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
        Inbox {
            generation: 0,
            revision,
            threads,
            sources: vec![SourceStatus {
                name: "Jira".to_owned(),
                configured: true,
                last_synced_at: Some(now),
                last_error: None,
            }],
            setup: Vec::new(),
            needs_config: false,
            fixtures: false,
            mention_names: Vec::new(),
        }
    }

    /// Replace only `OPS-4` while reusing the existing `Arc<Thread>` pointers for
    /// the other 199 threads, matching `SyncService::rebuild_and_publish`.
    fn update_single_thread(base: &[Arc<Thread>], title_suffix: &str) -> Arc<[Arc<Thread>]> {
        base.iter()
            .map(|thread| {
                if thread.id.as_str() == "ticket:OPS-4" {
                    let mut updated = (**thread).clone();
                    updated.title = format!("Harden background sync retry queue {title_suffix} #4");
                    Arc::new(updated)
                } else {
                    Arc::clone(thread)
                }
            })
            .collect()
    }

    #[derive(Clone)]
    struct HarnessProps {
        initial: Inbox,
        handle: Rc<RefCell<Option<AppState>>>,
    }

    impl PartialEq for HarnessProps {
        fn eq(&self, other: &Self) -> bool {
            Rc::ptr_eq(&self.handle, &other.handle)
        }
    }

    #[allow(non_snake_case)]
    fn TestHarness(props: HarnessProps) -> Element {
        let HarnessProps { initial, handle } = props;
        let state = use_app_state(initial);
        *handle.borrow_mut() = Some(state);
        rsx! {
            Outline {}
            Shelves {}
        }
    }

    /// The text nodes `mutations` creates
    fn created_text(mutations: &Mutations) -> Vec<&str> {
        mutations
            .edits
            .iter()
            .filter_map(|edit| match edit {
                Mutation::CreateTextNode { value, .. } => Some(value.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn opening_shelves_lists_them_below_my_work_and_pages_settled() {
        let handle: Rc<RefCell<Option<AppState>>> = Rc::new(RefCell::new(None));
        let threads: Arc<[Arc<Thread>]> = bench_threads("v1").into();
        let title_in = |state: fn(ThreadState) -> bool| -> HashSet<String> {
            threads
                .iter()
                .filter(|thread| state(thread.state))
                .map(|thread| thread.title.clone())
                .collect()
        };
        let snoozed = title_in(|state| matches!(state, ThreadState::Snoozed { .. }));
        let settled = title_in(|state| matches!(state, ThreadState::Settled { .. }));
        let mut vdom = VirtualDom::new_with_props(
            TestHarness,
            HarnessProps {
                initial: bench_inbox(1, Arc::clone(&threads)),
                handle: Rc::clone(&handle),
            },
        );
        vdom.rebuild(&mut Mutations::default());
        let state = handle.borrow().expect("state initialized");
        vdom.in_runtime(|| state.toggle_shelf(Shelf::Snoozed));
        assert_eq!(*state.shelves.peek(), None, "inert until the shelves load");
        let mut shelves = state.shelves;
        vdom.in_runtime(|| shelves.set(Some(HashSet::new())));

        vdom.in_runtime(|| state.toggle_shelf(Shelf::Snoozed));
        let mut opened = Mutations::default();
        vdom.render_immediate(&mut opened);
        let shown = created_text(&opened);
        assert_eq!(
            shown.iter().filter(|text| snoozed.contains(**text)).count(),
            snoozed.len()
        );
        assert!(
            !opened
                .edits
                .iter()
                .any(|edit| matches!(edit, Mutation::Remove { .. })),
            "opening a shelf keeps My work in place"
        );

        vdom.in_runtime(|| state.toggle_shelf(Shelf::Settled));
        let mut paged = Mutations::default();
        vdom.render_immediate(&mut paged);
        let shown = created_text(&paged);
        assert_eq!(
            shown.iter().filter(|text| settled.contains(**text)).count(),
            10
        );
        assert!(shown.contains(&"Show 25 more"));

        vdom.in_runtime(|| state.toggle_shelf(Shelf::Snoozed));
        vdom.render_immediate(&mut Mutations::default());
        assert_eq!(
            *state.shelves.peek(),
            Some(HashSet::from([Shelf::Settled])),
            "a second click closes only its own shelf"
        );
    }

    #[allow(non_snake_case)]
    fn ShellHarness(props: HarnessProps) -> Element {
        let HarnessProps { initial, handle } = props;
        let state = use_app_state(initial);
        *handle.borrow_mut() = Some(state);
        // The desk stands in for the workspace without the Settings screen,
        // which would load the real config
        rsx! {
            Desk { covered: (state.settings.open)() }
        }
    }

    /// The whole screen on fixture threads, with the webview's storage
    /// loaded empty
    struct Screen {
        vdom: VirtualDom,
        state: AppState,
        threads: Arc<[Arc<Thread>]>,
        revision: u64,
    }

    impl Screen {
        fn new(threads: Vec<Thread>) -> Self {
            let threads = threads.into_iter().map(Arc::new).collect::<Arc<[_]>>();
            let handle: Rc<RefCell<Option<AppState>>> = Rc::new(RefCell::new(None));
            let mut vdom = VirtualDom::new_with_props(
                ShellHarness,
                HarnessProps {
                    initial: bench_inbox(1, Arc::clone(&threads)),
                    handle: Rc::clone(&handle),
                },
            );
            vdom.rebuild(&mut Mutations::default());
            let state = handle.borrow().expect("state initialized");
            let mut screen = Self {
                vdom,
                state,
                threads,
                revision: 1,
            };
            screen.after(|mut state| {
                state.shelves.set(Some(HashSet::new()));
                state.pins.set(Some(Vec::new()));
                state.panels.set(Some(Panels::default()));
            });
            screen
        }

        fn after(&mut self, change: impl FnOnce(AppState)) -> String {
            let state = self.state;
            self.vdom.in_runtime(|| change(state));
            self.vdom.render_immediate(&mut Mutations::default());
            dioxus::ssr::render(&self.vdom)
        }

        /// Delivers `threads` as a newer inbox, as a sync does
        fn sync(&mut self, threads: Vec<Thread>) -> String {
            self.threads = threads.into_iter().map(Arc::new).collect();
            self.revision = self.revision.saturating_add(1);
            let inbox = bench_inbox(self.revision, Arc::clone(&self.threads));
            self.after(|state| state.receive(inbox))
        }

        fn id(&self, title: &str) -> ThreadId {
            self.threads
                .iter()
                .find(|thread| thread.title == title)
                .unwrap_or_else(|| panic!("no fixture {title}"))
                .id
                .clone()
        }

        /// The title of the item open from the start, the most recent in
        /// My work
        fn first_title(&self) -> String {
            let first = self.active().expect("an item open from the start");
            self.threads
                .iter()
                .find(|thread| thread.id == first)
                .map(|thread| thread.title.clone())
                .expect("the open item")
        }

        fn active(&self) -> Option<ThreadId> {
            let state = self.state;
            self.vdom.in_runtime(|| state.active())
        }
    }

    fn fixture_threads() -> Vec<Thread> {
        let now: Timestamp = assert_ok!("2026-12-10T12:00:00Z".parse());
        crate::fixtures::threads(now).expect("fixture threads")
    }

    fn details_of(title: &str) -> String {
        format!(r#"aria-label="Details of {title}""#)
    }

    const ACTIVITY: &str = r#"aria-label="Activity""#;

    #[test]
    fn details_follow_the_open_item_and_a_chosen_activity_page_survives_syncs() {
        let mut screen = Screen::new(fixture_threads());
        let first = screen.first_title();
        let first = first.as_str();
        let second = "Hold expiry";
        let html = screen.after(|_| {});
        assert!(
            html.contains(&details_of(first)),
            "the expanded item: {html}"
        );

        let html = screen.after(|state| state.show_rail(RailView::Activity));
        assert!(html.contains(ACTIVITY), "{html}");
        let html = screen.sync(fixture_threads());
        assert!(html.contains(ACTIVITY), "a sync keeps the user's page");
        let first_id = screen.id(first);
        let html = screen.after(|state| state.activate(first_id));
        assert!(html.contains(ACTIVITY), "the same item keeps the page");

        let second_id = screen.id(second);
        let toggled = second_id.clone();
        let html = screen.after(|state| state.toggle(&toggled));
        assert!(html.contains(&details_of(second)), "{html}");

        let html = screen.after(|state| state.show_rail(RailView::Activity));
        assert!(html.contains(ACTIVITY));
        let toggled = second_id;
        let html = screen.after(|state| state.toggle(&toggled));
        assert!(
            html.contains(ACTIVITY),
            "closing hands over to the previous item on the same page"
        );
        assert_eq!(screen.active(), Some(screen.id(first)));
        let html = screen.after(|state| state.show_rail(RailView::Details));
        assert!(html.contains(&details_of(first)));

        let toggled = screen.id(first);
        let html = screen.after(|state| state.toggle(&toggled));
        assert!(html.contains("Recent activity"), "{html}");
        assert_eq!(screen.active(), None);
    }

    #[test]
    fn items_open_in_another_section_or_a_closed_shelf_do_not_take_the_right_sidebar() {
        let mut screen = Screen::new(fixture_threads());
        let first_title = screen.first_title();
        let first = screen.id(&first_title);
        let html = screen.after(|state| state.show(Section::Todo));
        assert!(html.contains("Recent activity"), "{html}");
        assert_eq!(screen.active(), None);

        let todo = screen.id("@Me should the welcome email wait until KYC passes?");
        let toggled = todo.clone();
        screen.after(|state| state.toggle(&toggled));
        assert_eq!(screen.active(), Some(todo.clone()));
        let html = screen.after(|state| state.toggle(&todo));
        assert!(
            html.contains("Recent activity"),
            "no hand-over to the hidden item: {html}"
        );

        let html = screen.after(|state| state.show(Section::Inbox));
        assert!(html.contains(&details_of(&first_title)), "{html}");
        assert!(screen.state.expanded.peek().contains(&first));

        let waiting = screen.id("Bulk export endpoint");
        screen.after(|state| state.go_to(&waiting, None));
        assert_eq!(screen.active(), Some(waiting.clone()));
        let html = screen.after(|state| state.set_shelf(Shelf::Waiting, false));
        assert!(html.contains(&details_of(&first_title)), "{html}");
        assert!(screen.state.expanded.peek().contains(&waiting));
    }

    #[test]
    fn a_pin_opens_its_item_where_it_lives_on_its_tab() {
        let mut screen = Screen::new(fixture_threads());
        let waiting = screen.id("Bulk export endpoint");
        let pinned = waiting.clone();
        let html = screen.after(|state| state.toggle_pin(&pinned));
        assert!(html.contains("Unpin Bulk export endpoint"), "{html}");
        assert_eq!(*screen.state.pins.peek(), Some(vec![waiting.clone()]));

        let tab = "ticket:ORB-2071".to_owned();
        let html = screen.after(|state| state.go_to(&waiting, Some(tab.clone())));
        assert_eq!(
            *screen.state.shelves.peek(),
            Some(HashSet::from([Shelf::Waiting]))
        );
        assert_eq!(*screen.state.section.peek(), Section::Inbox);
        assert_eq!(screen.state.tabs.peek().get(&waiting), Some(&tab));
        assert!(html.contains(&details_of("Bulk export endpoint")), "{html}");
        assert!(
            html.contains(r#"class="nav-pin" aria-current="true""#),
            "the open pin is marked: {html}"
        );

        let pinned = waiting.clone();
        let html = screen.after(|state| state.toggle_pin(&pinned));
        assert!(!html.contains("Unpin Bulk export endpoint"));
    }

    #[test]
    fn showing_a_settled_item_past_the_first_page_lists_its_page() {
        let threads = bench_threads("v1")
            .iter()
            .map(|thread| (**thread).clone())
            .collect::<Vec<_>>();
        let mut screen = Screen::new(threads);
        let eleventh = screen
            .state
            .groups
            .peek()
            .settled
            .get(10)
            .expect("an 11th settled item")
            .id
            .clone();
        let item = format!(r#"id="item-{eleventh}""#);
        let html = screen.after(|state| state.set_shelf(Shelf::Settled, true));
        assert!(!html.contains(&item), "the first page stops at ten");

        let html = screen.after(|state| state.go_to(&eleventh, None));
        assert!(html.contains(&item), "{html}");
        assert_eq!(*screen.state.settled_shown.peek(), 35, "whole pages");
        assert_eq!(screen.active(), Some(eleventh));
        assert!(html.contains("Show 15 more"), "paging goes on from there");
    }

    #[rstest]
    #[case::closing_it(false)]
    #[case::searching_away(true)]
    fn an_item_read_while_open_stays_in_the_unread_list_until_it_closes_or_the_list_changes(
        #[case] search: bool,
    ) {
        let unread_at: Timestamp = assert_ok!("2026-12-01T00:00:00Z".parse());
        let mark = |threads: &mut Vec<Thread>, unread: bool| {
            for thread in threads
                .iter_mut()
                .filter(|thread| thread.title == "Hold expiry")
            {
                for context in &mut thread.contexts {
                    context.unread = unread.then_some(unread_at);
                }
            }
        };
        let mut threads = fixture_threads();
        mark(&mut threads, true);
        let mut screen = Screen::new(threads);
        let id = screen.id("Hold expiry");
        screen.after(|state| state.show(Section::Unread));
        let toggled = id.clone();
        screen.after(|state| state.toggle(&toggled));
        screen.after(|state| state.show_rail(RailView::Activity));

        // The dwell holds the item, then the read comes back with a sync
        let thread = screen
            .threads
            .iter()
            .find(|thread| thread.id == id)
            .map(Arc::clone)
            .expect("the item");
        let seen = view::unread_activity(std::iter::once(&*thread), |_| true);
        screen.after(|state| state.hold_seen(&seen));
        let mut read = fixture_threads();
        mark(&mut read, false);
        let html = screen.sync(read);
        assert!(html.contains(r#"id="item-ticket:ORB-2112""#), "{html}");
        assert!(html.contains(ACTIVITY), "the user's page holds");
        let groups = screen.state.groups.peek().clone();
        assert!(groups.unread.is_empty(), "counts follow what is unread");

        let html = if search {
            screen.after(|state| state.set_query(Some("nothing like it".to_owned())));
            screen.after(|state| state.set_query(None))
        } else {
            screen.after(|state| state.toggle(&id))
        };
        assert!(!html.contains(r#"id="item-ticket:ORB-2112""#), "{html}");
    }

    #[test]
    fn an_unread_shelved_item_in_the_unread_list_shows_once() {
        let unread_at: Timestamp = assert_ok!("2026-12-01T00:00:00Z".parse());
        let mut threads = fixture_threads();
        for thread in threads
            .iter_mut()
            .filter(|thread| thread.title == "Bulk export endpoint")
        {
            for context in &mut thread.contexts {
                context.unread = Some(unread_at);
            }
        }
        let mut screen = Screen::new(threads);
        let id = screen.id("Bulk export endpoint");
        screen.after(|state| state.show(Section::Unread));
        let html = screen.after(|state| state.toggle_shelf(Shelf::Waiting));
        assert_eq!(
            html.matches(&format!(r#"id="item-{id}""#)).count(),
            1,
            "{html}"
        );
        assert!(screen.state.visible.peek().contains(&id));
    }

    #[test]
    fn details_follow_a_direct_switch_between_items() {
        let mut screen = Screen::new(fixture_threads());
        let first = screen.active().expect("an open item");
        screen.after(|state| state.toggle_pin(&first));
        let other = screen.id("Hold expiry");
        let html = screen.after(|state| state.toggle(&other));
        assert!(html.contains(&details_of("Hold expiry")), "{html}");
        let (_, rail) = html.split_once(r#"id="rail""#).expect("the right sidebar");
        assert!(
            rail.contains("Pin</button>") && !rail.contains("Unpin"),
            "the details show the new item's pin: {rail}"
        );
    }

    #[test]
    fn hidden_sidebars_stay_hidden_and_narrow_windows_open_them_on_demand() {
        let mut screen = Screen::new(fixture_threads());
        let html = screen.after(|state| state.toggle_panel(Side::Left));
        assert_eq!(
            *screen.state.panels.peek(),
            Some(Panels {
                left: false,
                right: true
            })
        );
        assert!(
            html.contains(r#"id="navigator" class="side-panel side-left" aria-label="Workspace" data-collapsed="""#),
            "{html}"
        );
        assert!(html.contains(r#"aria-label="Show navigation""#));

        let other = screen.id("Hold expiry");
        let html = screen.after(|state| state.toggle(&other));
        assert!(html.contains(&details_of("Hold expiry")));
        assert!(
            !html.contains("data-drawer"),
            "opening an item opens no drawer"
        );

        let under_drawer = r#"class="flex min-w-0 flex-1 flex-col" inert="true""#;
        let html = screen.after(|state| state.toggle_drawer(Side::Right));
        assert!(html.contains("data-drawer") && html.contains("drawer-backdrop"));
        assert!(
            html.contains(under_drawer),
            "the outline under it rests: {html}"
        );
        let html = screen.after(|state| state.go_to(&other, None));
        assert!(
            !html.contains("data-drawer") && !html.contains(under_drawer),
            "showing an item closes the drawer"
        );
    }

    #[test]
    fn settings_leave_both_sidebars_and_their_drawers_inert() {
        let mut screen = Screen::new(fixture_threads());
        screen.after(|state| state.toggle_drawer(Side::Right));
        let html = screen.after(|mut state| state.settings.open.set(true));
        assert!(
            html.starts_with(r#"<div class="isolate flex min-h-0 flex-1" inert="true">"#),
            "the desk under the settings is inert: {html}"
        );
        for part in [
            r#"id="navigator""#,
            r#"id="rail""#,
            "drawer-backdrop",
            "data-motion-scroll",
        ] {
            assert!(html.contains(part), "{part} is missing: {html}");
        }
    }

    #[test]
    fn receive_ignores_same_or_older_revisions_and_updates_newer() {
        let handle: Rc<RefCell<Option<AppState>>> = Rc::new(RefCell::new(None));
        let base_threads: Arc<[Arc<Thread>]> = bench_threads("v1").into();
        let initial = bench_inbox(2, Arc::clone(&base_threads));
        let mut vdom = VirtualDom::new_with_props(
            TestHarness,
            HarnessProps {
                initial,
                handle: Rc::clone(&handle),
            },
        );
        vdom.rebuild(&mut Mutations::default());
        let state = handle.borrow().expect("state initialized");

        // Same revision or older revision causes zero mutations.
        for rev in [1, 2] {
            let older = bench_inbox(rev, Arc::clone(&base_threads));
            vdom.in_runtime(|| state.receive(older));
            let mut m = Mutations::default();
            vdom.render_immediate(&mut m);
            assert_eq!(m.edits.len(), 0);
        }

        // Newer revision with one changed thread updates the DOM.
        let updated = bench_inbox(3, update_single_thread(&base_threads, "v2"));
        vdom.in_runtime(|| state.receive(updated));
        let mut m = Mutations::default();
        vdom.render_immediate(&mut m);
        assert_ne!(m.edits.len(), 0);
    }

    #[test]
    #[ignore = "manual performance benchmark"]
    fn benchmark_ui_vdom_renders_200_threads() {
        const ITERATIONS: usize = 50;

        let handle: Rc<RefCell<Option<AppState>>> = Rc::new(RefCell::new(None));
        let base_threads: Arc<[Arc<Thread>]> = bench_threads("v1").into();
        let initial = bench_inbox(1, Arc::clone(&base_threads));
        let id_b = initial
            .threads
            .iter()
            .filter(|t| t.state == ThreadState::Inbox)
            .nth(1)
            .expect("inbox thread b")
            .id
            .clone();

        let mut vdom = VirtualDom::new_with_props(
            TestHarness,
            HarnessProps {
                initial: initial.clone(),
                handle: Rc::clone(&handle),
            },
        );
        let mut mutations = Mutations::default();
        let mount_start = Instant::now();
        vdom.rebuild(&mut mutations);
        let mount_ms = mount_start.elapsed().as_secs_f64() * 1000.0;
        let mount_edits = mutations.edits.len();

        let state = handle.borrow().expect("state initialized");

        // 1. Expanding and collapsing one item while another stays expanded.
        // An even number of toggles leaves it as it was.
        let mut toggle_times = Vec::with_capacity(ITERATIONS);
        let mut toggle_edits = 0_usize;
        for _ in 0..ITERATIONS {
            let t = Instant::now();
            vdom.in_runtime(|| state.toggle(&id_b));
            let mut m = Mutations::default();
            vdom.render_immediate(&mut m);
            toggle_times.push(t.elapsed());
            toggle_edits = m.edits.len();
        }

        // 2. Receiving an unchanged revision (e.g. duplicate/stale payload)
        let mut same_rev_times = Vec::with_capacity(ITERATIONS);
        let mut same_rev_edits = 0_usize;
        for _ in 0..ITERATIONS {
            let copy = initial.clone();
            let t = Instant::now();
            vdom.in_runtime(|| state.receive(copy));
            let mut m = Mutations::default();
            vdom.render_immediate(&mut m);
            same_rev_times.push(t.elapsed());
            same_rev_edits = m.edits.len();
        }

        // 3. Updating a collapsed thread (OPS-4) while another is expanded
        let variant_a = update_single_thread(&base_threads, "v1");
        let variant_b = update_single_thread(&base_threads, "v2");
        let mut unrelated_update_times = Vec::with_capacity(ITERATIONS);
        let mut unrelated_edits = 0_usize;
        let end_rev = u64::try_from(ITERATIONS)
            .expect("iterations fit u64")
            .saturating_add(1);
        for step in 2..=end_rev {
            let threads = if step.is_multiple_of(2) {
                Arc::clone(&variant_b)
            } else {
                Arc::clone(&variant_a)
            };
            let updated = bench_inbox(step, threads);
            let t = Instant::now();
            vdom.in_runtime(|| state.receive(updated));
            let mut m = Mutations::default();
            vdom.render_immediate(&mut m);
            unrelated_update_times.push(t.elapsed());
            unrelated_edits = m.edits.len();
        }

        let print = |label: &str, mut samples: Vec<Duration>, edits: usize| {
            samples.sort_unstable();
            let count = u32::try_from(samples.len()).expect("fits u32");
            let total_ms: f64 = samples.iter().map(|d| d.as_secs_f64() * 1000.0).sum();
            let p50_ms = samples[samples.len() / 2].as_secs_f64() * 1000.0;
            let mean_ms = total_ms / f64::from(count);
            println!("{label}: p50={p50_ms:.4} mean={mean_ms:.4} edits={edits}");
        };
        println!("BENCHMARK_UI_VDOM_200_THREADS mount_ms={mount_ms:.3} mount_edits={mount_edits}");
        print("toggle_expand_ms", toggle_times, toggle_edits);
        print("same_revision_receive_ms", same_rev_times, same_rev_edits);
        print(
            "unrelated_thread_update_ms",
            unrelated_update_times,
            unrelated_edits,
        );
    }
}
