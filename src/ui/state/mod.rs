//! Shared UI state ([`AppState`]) and derived reactive memos.

mod actions;
mod navigation;

use crate::{
    api::Inbox,
    domain::{Action, Thread, ThreadId, ThreadState},
    ui::{
        attention::selection::{AttentionState, use_attention_state},
        navigator::{self, Focus, Listing, Panels},
        settings::{SettingsState, use_settings_state},
        shortcuts::{ShortcutsState, use_shortcuts_state},
        snooze::{self, presets::SnoozePreset},
        standup::{StandupState, use_standup_state},
        view::{Groups, HandUnread, SearchQuery, Section, Shelf, Toast},
    },
};
use dioxus::prelude::*;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// A Start request for one item
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Starting {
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
pub(super) struct AppState {
    pub(super) inbox: Signal<Inbox>,
    /// [`Inbox::mention_names`], apart so messages ignore other inbox changes
    pub(super) mention_names: Memo<Vec<String>>,
    /// [`Inbox::threads`], apart so sync-status-only updates reuse the same slice
    pub(super) threads: Memo<Arc<[Arc<Thread>]>>,
    /// The inbox's threads by section
    pub(super) groups: Memo<Groups>,
    /// The parsed search query, `None` when closed or blank
    pub(super) active_query: Memo<Option<SearchQuery>>,
    /// The threads the outline lists, before the shelves
    pub(super) outline_threads: Memo<Vec<Arc<Thread>>>,
    /// The ids of [`Self::outline_threads`]
    pub(super) listed: Memo<HashSet<ThreadId>>,
    /// The items on screen, as [`navigator::visible_ids`] gives them
    pub(super) visible: Memo<HashSet<ThreadId>>,
    /// Expanded items. Ids outlive syncs, so an item that leaves and comes
    /// back opens as it was.
    pub(super) expanded: Signal<HashSet<ThreadId>>,
    /// The expanded items by when the user last worked in them, and the
    /// right sidebar's page
    pub(super) focus: Signal<Focus>,
    /// Expanded items read while open, which an unread list keeps showing
    /// until they close or the list changes
    pub(super) held: Signal<HashSet<ThreadId>>,
    /// Pinned items in pin order, `None` until they load from the webview's
    /// storage. They last across restarts.
    pub(super) pins: Signal<Option<Vec<ThreadId>>>,
    /// The sidebars the user shows, `None` until they load from the
    /// webview's storage, when both show. They last across restarts.
    pub(super) panels: Signal<Option<Panels>>,
    /// Whether the right sidebar shows beside the outline in PR reviews.
    /// Starts hidden and stays separate from [`Self::panels`].
    pub(super) review_rail: Signal<bool>,
    /// The sidebar open over the outline in a narrow window
    pub(super) drawer: Signal<Option<navigator::Side>>,
    /// The tab the user chose in each item, by [`crate::ui::view::Tab::key`]
    pub(super) tabs: Signal<HashMap<ThreadId, String>>,
    /// The order the user gave each item's tabs, by [`crate::ui::view::Tab::key`]. It
    /// lasts across restarts.
    pub(super) tab_orders: Signal<HashMap<ThreadId, Vec<String>>>,
    /// Start requests that are running or failed, by item
    pub(super) starting: Signal<HashMap<ThreadId, Starting>>,
    /// The context whose status is being saved, by [`crate::domain::Context::key`]
    pub(super) pending_status: Signal<Option<String>>,
    /// Long descriptions the user unfolded, by [`crate::domain::Context::key`]
    pub(super) unfolded: Signal<HashSet<String>>,
    pub(super) section: Signal<Section>,
    pub(super) attention: AttentionState,
    /// The shelves the user opened, `None` until they load from the
    /// webview's storage. They last across restarts.
    pub(super) shelves: Signal<Option<HashSet<Shelf>>>,
    /// How many Settled items the open shelf lists
    pub(super) settled_shown: Signal<usize>,
    /// `Some` while the search bar is open
    pub(super) query: Signal<Option<String>>,
    /// The new-note composer is open
    pub(super) composing: Signal<bool>,
    /// The last failed request, cleared by the next one that succeeds
    pub(super) notice: Signal<Option<String>>,
    /// A refresh the user asked for is running
    pub(super) syncing: Signal<bool>,
    /// The action whose request is running
    pub(super) pending_action: Signal<Option<Action>>,
    pub(super) standup: StandupState,
    pub(super) toast: Signal<Toast>,
    /// Show only unread work
    pub(super) unread_only: Signal<bool>,
    /// The open right-click menu
    pub(super) menu: Signal<Option<Menu>>,
    /// Contexts marked unread by hand, which pending dwell waits skip
    pub(super) hand_unread: Signal<HandUnread>,
    /// The snooze menu's presets. They last across restarts.
    pub(super) snooze_presets: Signal<Vec<SnoozePreset>>,
    /// The open snooze menu, by its element id
    pub(super) snooze_menu: Signal<Option<String>>,
    /// The item the custom snooze dialog is open for, and whether it snoozes
    /// the item or sets its wait reminder
    pub(super) custom_snooze: Signal<Option<(ThreadId, snooze::MenuKind)>>,
    /// The Settings screen
    pub(super) settings: SettingsState,
    pub(super) shortcuts: ShortcutsState,
}

/// A right-click menu on a work item or a tab
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Menu {
    /// Where it opened, in window coordinates
    pub(super) x: f64,
    pub(super) y: f64,
    /// The contexts it acts on, by [`crate::domain::Context::key`]
    pub(super) contexts: Vec<String>,
    /// They are unread, so the menu offers Mark read
    pub(super) unread: bool,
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
        let searching = query.read().is_some();
        let shelves = shelves.read();
        let Some(open) = shelves
            .as_ref()
            .filter(|open| !searching && !open.is_empty())
        else {
            return listed.read().clone();
        };
        let settled = if open.contains(&Shelf::Settled) {
            settled_shown()
        } else {
            0
        };
        navigator::visible_ids(&groups.read(), &listed.read(), Some(open), false, settled)
    })
}

/// Creates the shared state with the most recent inbox item expanded.
pub(super) fn use_app_state(inbox: Inbox) -> AppState {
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
    let snooze_presets = use_signal(|| snooze::presets::DEFAULT_PRESETS.to_vec());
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
