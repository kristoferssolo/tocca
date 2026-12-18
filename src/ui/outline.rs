//! The user's work as one outline, or as what needs them while Needs
//! attention is on show. Items expand in place, several at a time, with a side
//! tab per context that the user can reorder. Todo sits behind a switch in My
//! work's header; Waiting, Snoozed, and Settled open in place from a
//! bar pinned to the bottom of the window.

use crate::{
    domain::{Thread, ThreadId, ThreadState, Waiting},
    ui::{
        AppState, Standup, Starting,
        attention::{requests, split::AttentionSplit},
        detail::{AddTicketForm, Composer, ContextPanel, QuickDoneButton, review_source},
        focus_after_render,
        icons::{Glyph, Icon},
        navigator::{self, SETTLED_PAGE, Side},
        shortcuts::keymap::Command,
        sidebars::{SettingsButton, ShowPanel, StandupButton, use_panel_shown},
        snooze::{CustomSnoozeSlot, MenuKind, SnoozeMenu},
        standup::StandupPanel,
        time, use_replay,
        view::{self, Dwell, READ_DWELL_MS, Section, Shelf, StartKind, Tab},
    },
};
use dioxus::prelude::*;
use jiff::{Timestamp, tz::TimeZone};
use std::{
    cell::{Cell, RefCell},
    iter,
    rc::Rc,
    sync::Arc,
};

pub const SEARCH_ID: &str = "search";

/// The line of item `id`, which holds the keyboard focus while keys move
/// between items
pub fn row_id(id: &ThreadId) -> String {
    format!("row-{id}")
}

/// The side tab `key` of item `id`
pub fn tab_id(id: &ThreadId, key: &str) -> String {
    format!("tab-{id}-{key}")
}

#[component]
pub fn Outline() -> Element {
    let state = use_context::<AppState>();
    let groups = state.groups.read();
    let section = (state.section)();
    let query = state.active_query.read();
    let unread_only = (state.unread_only)();
    let shown = state.outline_threads.read();
    let attends = state.attends();
    let reviews = state.reviewing();
    let source = match shown.as_slice() {
        [thread] if reviews => view::single_review(thread).map(review_source),
        _ => None,
    };
    let source_in_header = source.is_some();
    let (title, list_id) = match &*query {
        Some(_) => ("Results", "results"),
        None => (section.title(), section.title()),
    };
    // An unread list keeps items read while open; its count is what is
    // still unread.
    let count = if attends {
        requests::immediate(&state.attention.shown.read())
    } else if unread_only || (query.is_none() && section == Section::Unread) {
        view::unread_count(&shown)
    } else {
        shown.len()
    };
    let pop = use_replay(count).class("pop-a", "pop-b");
    let empty = match (&*query, section) {
        (Some(_), _) if unread_only => "No unread matching work",
        (Some(_), _) => "No matching work",
        (None, _) if unread_only => "Nothing unread.",
        (None, Section::Inbox) => "Nothing needs you.",
        (None, _) => "Nothing here.",
    };
    rsx! {
        div {
            class: "work-outline mx-auto w-full px-5 pt-1",
            class: if attends { "attention-view" },
            class: if reviews { "reviews-view" } else { "max-w-[1100px]" },
            Header {
                source,
                title,
                count,
                pop,
                searching: query.is_some(),
                todo_count: groups.todo.len(),
                todo_unread: groups.section_unread(Section::Todo),
                any_unread: !groups.unread.is_empty(),
            }
            SearchBar {}
            Notices {}
            StandupSlot {}
            ComposerSlot {}
            if attends {
                AttentionSplit {}
            } else {
                // A one-item keyed list, so switching sections mounts a new list
                // that the row motion treats as fresh instead of animating every
                // row out and in.
                for id in iter::once(list_id) {
                    ul {
                        key: "{id}",
                        class: "relative",
                        "data-motion-list": "{id}",
                        for thread in shown.iter() {
                            WorkItem {
                                key: "{thread.id}",
                                thread: Arc::clone(thread),
                                reviews,
                                source_in_header,
                            }
                        }
                    }
                }
                if shown.is_empty() {
                    p { class: "px-1 py-6 text-muted", "{empty}" }
                }
            }
            UndoToast {}
            ReadMenu {}
            CustomSnoozeSlot {}
        }
    }
}

#[component]
fn StandupSlot() -> Element {
    let state = use_context::<AppState>();
    let standup = state.standup.shown.read();
    if *standup == Standup::Closed {
        return rsx! {};
    }
    rsx! {
        StandupPanel { standup: standup.clone() }
    }
}

#[component]
fn ComposerSlot() -> Element {
    let state = use_context::<AppState>();
    if !(state.composing)() {
        return rsx! {};
    }
    rsx! {
        div { class: "mb-3 flex px-1",
            Composer { target: None }
        }
    }
}

/// The section's title and count, the switches to Needs attention, My work,
/// and Todo, and the tools.
#[component]
fn Header(
    source: Option<Element>,
    title: &'static str,
    count: usize,
    pop: &'static str,
    searching: bool,
    todo_count: usize,
    todo_unread: usize,
    any_unread: bool,
) -> Element {
    let state = use_context::<AppState>();
    let section = (state.section)();
    let search_open = use_memo(move || state.query.read().is_some())();
    let unread_only = (state.unread_only)();
    let navigator_shown = use_panel_shown(Side::Left);
    let shortcuts = state.shortcuts;
    let in_work = !searching && section == Section::Inbox;
    let searching_attention = searching && section == Section::Attention;
    let other = if in_work || searching_attention {
        Section::Attention
    } else {
        Section::Inbox
    };
    let reviews = state.reviewing();
    let mut tools_open = use_signal(|| false);
    let actions = rsx! {
        if any_unread {
            button {
                r#type: "button",
                class: "btn-text",
                onclick: move |_| state.mark_all_read(),
                "Mark all read"
            }
        }
        button {
            r#type: "button",
            class: "btn-text",
            class: if unread_only { "text-text" },
            aria_pressed: unread_only,
            onclick: move |_| state.toggle_unread_only(),
            "Unread"
        }
        if !reviews {
            button {
                r#type: "button",
                class: "btn-text",
                onclick: move |_| state.show(other),
                "{other.title()}"
            }
        }
        if in_work && todo_count > 0 {
            button {
                r#type: "button",
                class: "btn-text",
                class: if todo_unread > 0 { "new-count text-blue hover:text-blue" },
                onclick: move |_| state.show(Section::Todo),
                if todo_unread > 0 {
                    "{todo_unread} new"
                } else {
                    "Todo {todo_count}"
                }
            }
        }
        StandupButton { in_header: true }
        button {
            r#type: "button",
            class: "btn-icon",
            "data-tip": shortcuts.tip("New note", Command::NewNote),
            "data-tip-side": "bottom",
            aria_label: "New note",
            aria_keyshortcuts: shortcuts.aria(Command::NewNote),
            aria_pressed: (state.composing)(),
            onclick: move |_| {
                let mut composing = state.composing;
                composing.toggle();
            },
            Icon { glyph: Glyph::Plus }
        }
        button {
            r#type: "button",
            class: "btn-icon",
            class: if navigator_shown { "panel-narrow" },
            "data-tip": shortcuts.tip("Search", Command::Search),
            "data-tip-side": "bottom",
            aria_label: "Search work",
            aria_keyshortcuts: shortcuts.aria(Command::Search),
            aria_pressed: search_open,
            onclick: move |_| state.toggle_search(),
            Icon { glyph: Glyph::Search }
        }
        SettingsButton { in_header: true }
    };
    rsx! {
        header { class: "flex flex-wrap items-center gap-x-2.5 gap-y-1 px-1 pb-3",
            ShowPanel { side: Side::Left }
            if let Some(source) = source {
                h1 { class: "sr-only", "{title}" }
                {source}
            } else {
                h1 { class: "text-[19px] font-[620] tracking-[-0.5px] whitespace-nowrap text-text",
                    "{title}"
                }
                span { class: "text-xs text-muted {pop}", "{count}" }
            }
            div { class: "ml-auto flex items-center gap-1",
                if !reviews {
                    {actions.clone()}
                } else if unread_only && !tools_open() {
                    button {
                        r#type: "button",
                        class: "btn-text text-text",
                        aria_pressed: "true",
                        onclick: move |_| state.toggle_unread_only(),
                        "Unread"
                    }
                }
                ShowPanel { side: Side::Right }
                if reviews {
                    button {
                        r#type: "button",
                        class: "btn-icon",
                        aria_label: "Workspace actions",
                        "data-tip": "Workspace actions",
                        "data-tip-side": "bottom",
                        aria_expanded: tools_open(),
                        onclick: move |_| tools_open.toggle(),
                        Icon { glyph: Glyph::More }
                    }
                }
            }
            if reviews && tools_open() {
                div { class: "flex w-full flex-wrap items-center justify-end gap-1",
                    {actions}
                }
            }
        }
    }
}

/// Filters every section by title, key, person, or text while the navigator
/// and its search field are out of view. Escape closes it.
#[component]
fn SearchBar() -> Element {
    let state = use_context::<AppState>();
    let navigator_shown = use_panel_shown(Side::Left);
    let Some(query) = state.query.read().clone() else {
        return rsx! {};
    };
    rsx! {
        div {
            class: "outline-search",
            class: if navigator_shown { "panel-narrow" },
            Icon { glyph: Glyph::Search }
            input {
                id: SEARCH_ID,
                class: "min-w-0 flex-1 bg-transparent py-1 text-text outline-none placeholder:text-muted",
                aria_label: "Find work",
                placeholder: "Find work, tickets or people",
                autofocus: true,
                value: "{query}",
                oninput: move |event| state.set_query(Some(event.value())),
                onkeydown: move |event| {
                    if event.key() == Key::Escape {
                        state.toggle_search();
                    }
                },
            }
            button {
                r#type: "button",
                class: "btn-text",
                onclick: move |_| state.toggle_search(),
                "Close"
            }
        }
    }
}

/// Fixture mode, setup problems, and the last failed request.
#[component]
fn Notices() -> Element {
    let state = use_context::<AppState>();
    let status = use_memo(move || {
        let inbox = state.inbox.read();
        (inbox.setup.clone(), inbox.fixtures)
    });
    let (setup, fixtures) = &*status.read();
    let notice = state.notice.read().clone();
    if setup.is_empty() && !fixtures && notice.is_none() {
        return rsx! {};
    }
    rsx! {
        div { class: "space-y-0.5 px-1 pb-3 text-xs text-muted", role: "status",
            if *fixtures {
                p { "Fixture data. Changes are disabled." }
            }
            for line in setup.iter() {
                p { key: "{line}", "{line}" }
            }
            if !setup.is_empty() && !fixtures {
                button {
                    r#type: "button",
                    class: "btn-text -ml-1 text-text",
                    onclick: move |_| state.settings.show(None),
                    "Open settings"
                }
            }
            if let Some(notice) = notice {
                p { class: "text-text", "{notice}" }
            }
        }
    }
}

/// A work item: one dense line that expands in place into its contexts.
#[component]
fn WorkItem(
    thread: Arc<Thread>,
    #[props(default)] reviews: bool,
    #[props(default)] source_in_header: bool,
) -> Element {
    let state = use_context::<AppState>();
    let expanded_id = thread.id.clone();
    // Rows are keyed by thread id, so a memo per row means expanding one item
    // re-renders only that row.
    let expanded = use_memo(move || state.expanded.read().contains(&expanded_id))();
    let reading = view::single_review(&thread).filter(|_| reviews && expanded);
    let title = reading.map_or(thread.title.as_str(), view::review_title);
    let unread = view::is_unread(&thread);
    let now = Timestamp::now();
    let next = if is_marked(thread.state) || thread.waiting.is_some() {
        view::next_step(&thread, now, &TimeZone::system())
    } else {
        view::next_step(&thread, now, &TimeZone::UTC)
    };
    let age = time::age(thread.updated_at, now);
    let key = view::key(&thread);
    let icons = view::row_icons(&thread);
    let blocked = view::thread_blocked_by(&thread);
    let detail_id = format!("work-{}", thread.id);
    let toggle_id = thread.id.clone();
    let item_id = format!("item-{}", thread.id);
    let row = row_id(&thread.id);
    let data_id = thread.id.clone();
    let menu_thread = Arc::clone(&thread);
    rsx! {
        li {
            id: "{item_id}",
            class: "work-item",
            "data-item": "{data_id}",
            class: if reading.is_some() { "review-reading" },
            div { class: "work-line",
                button {
                    r#type: "button",
                    id: "{row}",
                    class: "work-toggle",
                    aria_expanded: expanded,
                    aria_controls: "{detail_id}",
                    aria_keyshortcuts: state.shortcuts.aria(Command::ToggleRead),
                    onclick: move |_| state.toggle(&toggle_id),
                    oncontextmenu: move |event| {
                        event.prevent_default();
                        let at = event.client_coordinates();
                        let keys = view::readable_keys(&menu_thread, 0..menu_thread.contexts.len());
                        state.open_menu(at.x, at.y, keys, unread);
                    },
                    span { class: "chevron work-chevron",
                        Icon { glyph: Glyph::ChevronRight }
                    }
                    span {
                        class: "work-title",
                        class: if unread { "work-title-unread" },
                        if unread {
                            span { class: "new-dot", "aria-hidden": "true" }
                            span { class: "sr-only", "Unread: " }
                        }
                        "{title}"
                    }
                    if reading.is_none() {
                        if let Some(key) = key.filter(|key| !reviews || !title.starts_with(key)) {
                            span { class: "work-key", "{key}" }
                        }
                        span { class: "work-icons",
                            for icon in icons {
                                span {
                                    class: "{icon.icon.app_class()}",
                                    class: if !icon.mine { "opacity-40" },
                                    "data-tip": "{icon.label}",
                                    Icon { glyph: icon.icon.into() }
                                }
                            }
                        }
                        if next.is_some() || blocked.is_some() {
                            span {
                                class: "work-next",
                                class: if next.as_ref().is_some_and(|next| next.mine) { "text-blue" } else { "text-muted" },
                                if let Some(blocked) = &blocked {
                                    span {
                                        class: "work-blocked",
                                        "data-tip": "{blocked}",
                                        "Blocked"
                                    }
                                    span { class: "sr-only", ": {blocked}" }
                                    if next.is_some() {
                                        span { class: "text-muted", " · " }
                                    }
                                }
                                if let Some(next) = &next {
                                    "{next.text}"
                                }
                            }
                        }
                        span { class: "work-age", "{age}" }
                    }
                }
                if !reviews || !expanded {
                    RowActions {
                        id: thread.id.clone(),
                        state: thread.state,
                        start: view::start_kind(&thread),
                        waiting: thread.waiting,
                        asked: thread.asked.is_some(),
                    }
                }
            }
            if reading.is_some() && (thread.waiting.is_some() || is_marked(thread.state))
                && let Some(next) = &next
            {
                p {
                    class: "ml-[27px] text-xs",
                    class: if next.mine { "text-blue" } else { "text-muted" },
                    "{next.text}"
                }
            }
            if expanded {
                Detail {
                    id: detail_id.clone(),
                    thread: Arc::clone(&thread),
                    reviews,
                    source_in_header,
                }
            }
        }
    }
}

/// Start for an item that asks something, then Snooze, Waiting, and Settle,
/// on hover or focus; Remind, then Resume for a wait set by hand or Snooze,
/// and Settle for a waiting item; or Back to inbox for a snoozed or settled
/// item.
#[component]
fn RowActions(
    id: ThreadId,
    state: ThreadState,
    start: Option<StartKind>,
    waiting: Option<Waiting>,
    asked: bool,
) -> Element {
    let app = use_context::<AppState>();
    if state == ThreadState::Waiting {
        let reminder = waiting.and_then(|waiting| waiting.remind_at);
        let resume_id = id.clone();
        return rsx! {
            span { class: "row-actions",
                SnoozeMenu {
                    id: id.clone(),
                    menu_id: format!("remind-row-{id}"),
                    labelled: false,
                    kind: MenuKind::Remind,
                    reminder,
                }
                if waiting.is_some() {
                    button {
                        r#type: "button",
                        class: "btn-icon",
                        "data-tip": app.shortcuts.tip("Resume", Command::Reopen),
                        aria_label: "Resume",
                        onclick: move |_| app.reopen(resume_id.clone()),
                        Icon { glyph: Glyph::Undo }
                    }
                } else {
                    SnoozeMenu {
                        id: id.clone(),
                        menu_id: format!("snooze-row-{id}"),
                        labelled: false,
                    }
                }
                button {
                    r#type: "button",
                    class: "btn-icon btn-label",
                    "data-tip": app.shortcuts.tip("Settle", Command::Settle),
                    onclick: move |_| app.settle(id.clone()),
                    Icon { glyph: Glyph::Check }
                    "Settle"
                }
            }
        };
    }
    if is_marked(state) {
        return rsx! {
            span { class: "row-actions",
                button {
                    r#type: "button",
                    class: "btn-icon",
                    "data-tip": app.shortcuts.tip("Back to inbox", Command::Reopen),
                    aria_label: "Back to inbox",
                    onclick: move |_| app.reopen(id.clone()),
                    Icon { glyph: Glyph::Undo }
                }
            }
        };
    }
    let start_id = id.clone();
    rsx! {
        span { class: "row-actions",
            if let Some(kind) = start {
                StartButton { id: start_id, kind }
            }
            SnoozeMenu {
                id: id.clone(),
                menu_id: format!("snooze-row-{id}"),
                labelled: false,
            }
            WaitButton { id: id.clone(), labelled: false, suggested: asked }
            button {
                r#type: "button",
                class: "btn-icon btn-label",
                "data-tip": app.shortcuts.tip("Settle", Command::Settle),
                onclick: move |_| app.settle(id.clone()),
                Icon { glyph: Glyph::Check }
                "Settle"
            }
        }
    }
}

/// Puts an item in Waiting without a reminder, in one click. `suggested`
/// lights it when the user's question has no reply yet.
#[component]
fn WaitButton(id: ThreadId, labelled: bool, suggested: bool) -> Element {
    let app = use_context::<AppState>();
    let tip = if suggested {
        "Waiting: your question has no reply yet"
    } else {
        "Waiting on someone else"
    };
    rsx! {
        button {
            r#type: "button",
            class: if labelled { "btn-icon btn-label" } else { "btn-icon" },
            class: if suggested { "text-blue" },
            "data-tip": app.shortcuts.tip(tip, Command::Wait),
            aria_label: (!labelled).then_some(tip),
            onclick: move |_| app.wait(id.clone(), None),
            Icon { glyph: Glyph::Hourglass }
            if labelled {
                "Waiting"
            }
        }
    }
}

pub const fn is_marked(state: ThreadState) -> bool {
    matches!(
        state,
        ThreadState::Snoozed { .. } | ThreadState::Settled { .. }
    )
}

/// An expanded item: side tabs when it has more than one source, the open
/// tab's conversation, and a note composer with Start, Snooze, and Settle.
#[component]
fn Detail(id: String, thread: Arc<Thread>, reviews: bool, source_in_header: bool) -> Element {
    let state = use_context::<AppState>();
    let chosen_for = thread.id.clone();
    let chosen = use_memo(move || state.tabs.read().get(&chosen_for).cloned())();
    let order_for = thread.id.clone();
    let saved = use_memo(move || state.tab_orders.read().get(&order_for).cloned())();
    let drag = TabDrag {
        dragging: use_signal(|| None),
        preview: use_signal(|| None),
        over: use_signal(|| None),
    };
    let resting = view::order_tabs(view::tabs(&thread), saved.as_deref());
    let resting_keys = resting
        .iter()
        .map(|tab| tab.key.clone())
        .collect::<Vec<_>>();
    // The open tab comes from the saved order, so a drag never switches it.
    let active_key = resting
        .get(view::active_tab(
            &thread,
            &resting,
            chosen.as_deref(),
            reviews,
        ))
        .map(|tab| tab.key.clone());
    // A drag whose tab has gone never ends here, so its preview is dropped.
    let dragged_shown = drag
        .dragging
        .read()
        .as_ref()
        .is_some_and(|key| resting_keys.contains(key));
    let preview = drag.preview.read().clone().filter(|_| dragged_shown);
    let tabs = match preview.as_deref() {
        Some(order) => view::order_tabs(resting, Some(order)),
        None => resting,
    };
    let active = active_key
        .and_then(|key| tabs.iter().position(|tab| tab.key == key))
        .unwrap_or_default();
    let multi = tabs.len() > 1;
    let tab_id = |tab: &Tab| tab_id(&thread.id, &tab.key);
    let active_tab = tabs.get(active);
    let labelled_by = active_tab.filter(|_| multi).map(tab_id);
    let contexts = active_tab.map_or_default(|tab| {
        tab.contexts
            .iter()
            .filter_map(|&index| {
                thread
                    .contexts
                    .get(index)
                    .map(|context| (index, context.context.key()))
            })
            .collect::<Vec<_>>()
    });
    let tab_ids = tabs
        .iter()
        .map(|tab| (tab.key.clone(), tab_id(tab)))
        .collect::<Arc<[_]>>();
    let saved_order: Option<Arc<[String]>> = saved.map(Arc::from);
    let start = view::start_kind(&thread);
    let mut adding = use_signal(|| false);
    let shown_contexts = active_tab.map_or_default(|tab| tab.contexts.clone());
    let shown_keys = view::readable_keys(&thread, shown_contexts.iter().copied());
    let activity = view::latest_activity(&thread, &shown_contexts);
    use_read_after_dwell(
        thread.id.clone(),
        format!("{id}-panel"),
        shown_keys,
        activity,
    );
    let add_ticket = rsx! {
        button {
            r#type: "button",
            class: if multi { "work-tab work-tab-add" } else { "btn-text text-xs" },
            aria_expanded: if adding() { "true" } else { "false" },
            onclick: move |_| adding.toggle(),
            "Add ticket…"
        }
    };
    let reading = reviews
        && contexts.iter().any(|(index, _)| {
            thread
                .contexts
                .get(*index)
                .and_then(view::open_review)
                .is_some()
        });
    let review_actions = reading.then(|| {
        rsx! {
            PinButton { id: thread.id.clone() }
            if !multi {
                {add_ticket.clone()}
            }
            if thread.state == ThreadState::Waiting && thread.waiting.is_none() {
                SnoozeMenu {
                    id: thread.id.clone(),
                    menu_id: format!("remind-detail-{}", thread.id),
                    labelled: true,
                    kind: MenuKind::Remind,
                }
            } else if thread.state != ThreadState::Waiting && !is_marked(thread.state) {
                WaitButton {
                    id: thread.id.clone(),
                    labelled: true,
                    suggested: thread.asked.is_some(),
                }
            }
        }
    });
    let drop_thread = thread.id.clone();
    let focus_thread = thread.id.clone();
    let press_thread = thread.id.clone();
    rsx! {
        div {
            id: "{id}",
            class: "work-detail",
            class: if multi { "work-tree" },
            // Working in an item, by keyboard or pointer, makes it the one the
            // right sidebar details
            onfocusin: move |_| state.activate(focus_thread.clone()),
            onmousedown: move |_| state.activate(press_thread.clone()),
            div { class: if multi { "work-inner" },
                if multi {
                    div {
                        class: "work-side",
                        // The whole side column takes the drop, so letting go
                        // in a gap or on Add ticket keeps the shown order.
                        ondragover: move |event| {
                            if drag.dragging.peek().is_some() {
                                event.prevent_default();
                            }
                        },
                        ondrop: move |event| {
                            event.prevent_default();
                            // Shown tabs lead the order, so a drag that put the
                            // tab back where it was saves nothing.
                            if let Some(order) = drag.finish()
                                && !order.starts_with(&resting_keys)
                            {
                                state.order_tabs(drop_thread.clone(), order);
                            }
                        },
                        div {
                            role: "tablist",
                            aria_label: "{thread.title}",
                            aria_orientation: "vertical",
                            class: "work-tabs",
                            "data-motion-list": "tabs",
                            for (index, tab) in tabs.iter().enumerate() {
                                TabButton {
                                    key: "{tab.key}",
                                    thread: thread.id.clone(),
                                    tab: tab.clone(),
                                    dom_id: tab_id(tab),
                                    panel: format!("{id}-panel"),
                                    selected: index == active,
                                    index,
                                    all: Arc::clone(&tab_ids),
                                    saved: saved_order.clone(),
                                    drag,
                                }
                            }
                        }
                        {add_ticket.clone()}
                    }
                }
                div { class: "min-w-0",
                    div {
                        id: "{id}-panel",
                        class: "work-panel",
                        role: if multi { "tabpanel" },
                        aria_labelledby: labelled_by,
                        for (index, context_key) in contexts {
                            ContextPanel {
                                key: "{context_key}",
                                thread: Arc::clone(&thread),
                                index,
                                context_key,
                                show_icon: !multi,
                                review_actions: review_actions.clone(),
                                source_in_header,
                            }
                        }
                    }
                    div {
                        class: "flex flex-wrap items-center gap-2 pt-4",
                        class: if reading { "review-footer" },
                        Composer {
                            compact: reading,
                            key: "{thread.id}",
                            target: Some(thread.id.clone()),
                        }
                        span { class: "flex items-center gap-0.5",
                            if let Some(kind) = start {
                                StartButton { id: thread.id.clone(), kind }
                            }
                            MarkButtons {
                                compact: reading,
                                id: thread.id.clone(),
                                state: thread.state,
                                waiting: thread.waiting,
                                asked: thread.asked.is_some(),
                            }
                            if !reading {
                                PinButton { id: thread.id.clone() }
                            }
                        }
                        if !multi && !reading {
                            {add_ticket}
                        }
                    }
                    if adding() {
                        AddTicketForm { thread: Arc::clone(&thread), adding }
                    }
                    StartFailure {
                        id: thread.id.clone(),
                        kind: start.unwrap_or(StartKind::Move),
                    }
                }
            }
        }
    }
}

/// Takes up an item's asks, moving a linked ticket that is still to do in
/// Jira first. `kind` names what that does; the label also says while it
/// runs and after it failed.
#[component]
pub fn StartButton(id: ThreadId, kind: StartKind, #[props(default)] primary: bool) -> Element {
    let state = use_context::<AppState>();
    let status_for = id.clone();
    let status = use_memo(move || state.starting.read().get(&status_for).cloned())();
    let (label, pending) = match status {
        Some(Starting::Pending) => (kind.pending_label(), true),
        Some(Starting::Failed(_)) => (kind.retry_label(), false),
        None => (kind.label(), false),
    };
    rsx! {
        button {
            r#type: "button",
            class: if primary { "btn btn-primary btn-small" } else { "btn-icon btn-label" },
            "data-tip": kind.tip(),
            disabled: pending,
            onclick: move |_| state.start(id.clone()),
            Icon { glyph: Glyph::ArrowUp }
            "{label}"
        }
    }
}

/// Why the last Start of an item failed, until it is tried again.
#[component]
pub fn StartFailure(id: ThreadId, kind: StartKind) -> Element {
    let state = use_context::<AppState>();
    let failure = use_memo(move || match state.starting.read().get(&id) {
        Some(Starting::Failed(message)) => Some(message.clone()),
        _ => None,
    })();
    let Some(message) = failure else {
        return rsx! {};
    };
    rsx! {
        p { class: "pt-2 text-xs text-pr-closed", role: "alert", "{kind.failure()}: {message}" }
    }
}

/// A side tab drag in progress. While it lasts the tabs show `preview`, the
/// order a drop would save, so the other tabs slide aside under the pointer.
#[derive(Clone, Copy, PartialEq)]
struct TabDrag {
    /// The dragged tab's key.
    dragging: Signal<Option<String>>,
    /// The order to save on a drop, once the dragged tab has moved.
    preview: Signal<Option<Vec<String>>>,
    /// The tab the pointer last entered. A tab that just gave up its place
    /// slides away under the pointer, and entering it then must not move the
    /// dragged tab back.
    over: Signal<Option<String>>,
}

impl TabDrag {
    fn start(mut self, key: String) {
        self.preview.set(None);
        self.over.set(None);
        self.dragging.set(Some(key));
    }

    /// Shows the dragged tab in the place of `target`, the tab under the
    /// pointer. `shown` is the order last rendered; a preview not yet on
    /// screen takes its place.
    fn enter(mut self, target: &str, shown: &[String], saved: Option<&[String]>) {
        let Some(moved) = self.dragging.peek().clone() else {
            return;
        };
        if self.over.peek().as_deref() == Some(target) {
            return;
        }
        self.over.set(Some(target.to_owned()));
        if moved == target {
            return;
        }
        let base = self.preview.peek().clone();
        let shown = base.as_deref().unwrap_or(shown);
        self.preview
            .set(Some(view::move_tab(shown, saved, &moved, Some(target))));
    }

    /// Ends the drag, returning the order to save if the dragged tab moved.
    fn finish(mut self) -> Option<Vec<String>> {
        self.dragging.set(None);
        self.over.set(None);
        self.preview.take()
    }
}

/// One side tab. Arrow keys, Home, and End move between tabs and open them;
/// Alt with an arrow key moves the tab itself, as does dragging it. A drag
/// shows the new order as it goes; the side column saves it on the drop.
/// Hovering a tab shows its quick Done button.
#[component]
fn TabButton(
    thread: ThreadId,
    tab: Tab,
    dom_id: String,
    panel: String,
    selected: bool,
    index: usize,
    all: Arc<[(String, String)]>,
    saved: Option<Arc<[String]>>,
    drag: TabDrag,
) -> Element {
    let state = use_context::<AppState>();
    let click_thread = thread.clone();
    let click_key = tab.key.clone();
    let drag_key = tab.key.clone();
    let enter_key = tab.key.clone();
    let enter_all = Arc::clone(&all);
    let enter_saved = saved.clone();
    let menu_keys = tab.readable_keys();
    let keys = iter::once("Alt+ArrowUp Alt+ArrowDown".to_owned())
        .chain(state.shortcuts.aria(Command::ToggleRead))
        .collect::<Vec<_>>()
        .join(" ");
    let unread = tab.unread;
    let is_dragged = drag.dragging.read().as_deref() == Some(tab.key.as_str());
    let hint = if tab.title == tab.label {
        None
    } else {
        Some(tab.title.clone())
    };
    let quick_key = tab.key.clone();
    rsx! {
        div {
            class: "work-tab-item",
            style: "--tab-tint: var(--color-{tab.icon.tint()})",
            ondragenter: move |_| {
                let shown = enter_all.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>();
                drag.enter(&enter_key, &shown, enter_saved.as_deref());
            },
            button {
                r#type: "button",
                role: "tab",
                id: "{dom_id}",
                class: "work-tab",
                class: if is_dragged { "work-tab-dragged" },
                "data-tip": hint,
                aria_selected: selected,
                aria_controls: "{panel}",
                aria_keyshortcuts: "{keys}",
                tabindex: if selected { "0" } else { "-1" },
                draggable: "true",
                ondragstart: move |_| drag.start(drag_key.clone()),
                // A drop on the side column has saved the order by now; any
                // other end puts the tabs back.
                ondragend: move |_| {
                    drag.finish();
                },
                onclick: move |_| state.choose_tab(click_thread.clone(), click_key.clone()),
                oncontextmenu: move |event| {
                    event.prevent_default();
                    let at = event.client_coordinates();
                    state.open_menu(at.x, at.y, menu_keys.clone(), unread);
                },
                onkeydown: move |event| {
                    let key = event.key();
                    let back = matches!(key, Key::ArrowUp | Key::ArrowLeft);
                    let forward = matches!(key, Key::ArrowDown | Key::ArrowRight);
                    if event.modifiers().contains(Modifiers::ALT) && (back || forward) {
                        event.prevent_default();
                        let shown = all.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>();
                        let order = view::step_tab(&shown, saved.as_deref(), &tab.key, back);
                        state.order_tabs(thread.clone(), order);
                        focus_after_render(dom_id.clone());
                        return;
                    }
                    let last = all.len().saturating_sub(1);
                    let target = match key {
                        _ if forward && index >= last => 0,
                        _ if forward => index.saturating_add(1),
                        _ if back && index == 0 => last,
                        _ if back => index.saturating_sub(1),
                        Key::Home => 0,
                        Key::End => last,
                        _ => return,
                    };
                    event.prevent_default();
                    let Some((key, dom_id)) = all.get(target).cloned() else {
                        return;
                    };
                    state.choose_tab(thread.clone(), key);
                    focus_after_render(dom_id);
                },
                span { class: "{tab.icon.app_class()}",
                    Icon { glyph: tab.icon.into() }
                }
                span { class: "work-tab-label", "{tab.label}" }
                if let Some(blocked) = &tab.blocked {
                    span { class: "work-tab-blocked", "data-tip": "{blocked}", "Blocked" }
                    span { class: "sr-only", ", {blocked}" }
                }
                if tab.unread {
                    span {
                        class: "new-dot work-tab-unread",
                        "aria-hidden": "true",
                    }
                    span { class: "sr-only", ", unread" }
                } else if tab.done {
                    span { class: "work-tab-done text-ok",
                        Icon { glyph: Glyph::Check }
                    }
                    span { class: "sr-only", ", done" }
                }
            }
            if let Some(quick) = tab.quick_done {
                QuickDoneButton {
                    context_key: quick_key,
                    quick,
                    class: "work-tab-quick",
                    focusable: false,
                }
            }
        }
    }
}

/// Resolves `true` once the element whose id it receives has been on screen
/// in a visible window, and not under the Settings screen, for the
/// milliseconds it receives next, without a break, or `false` when it
/// receives anything after that.
const READ_AFTER_DWELL_SCRIPT: &str = r#"
const [id, ms] = await dioxus.recv();
const panel = document.getElementById(id);
if (!panel) return false;
return await new Promise((done) => {
  let inView = false;
  let timer;
  const covered = () => panel.closest("[inert]") !== null;
  const arm = () => {
    clearTimeout(timer);
    if (inView && document.visibilityState === "visible" && !covered()) {
      timer = setTimeout(() => finish(true), ms);
    }
  };
  const observer = new IntersectionObserver((entries) => {
    inView = entries.some((entry) => entry.isIntersecting);
    arm();
  }, { rootMargin: "-24px 0px" });
  const inert = new MutationObserver(arm);
  const finish = (read) => {
    clearTimeout(timer);
    observer.disconnect();
    inert.disconnect();
    document.removeEventListener("visibilitychange", arm);
    done(read);
  };
  observer.observe(panel);
  inert.observe(document.body, { attributes: true, attributeFilter: ["inert"], subtree: true });
  document.addEventListener("visibilitychange", arm);
  dioxus.recv().then(() => finish(false));
});
"#;

/// Waits for the shown contexts `keys` of item `id` to stay on screen in
/// `panel` for a moment, then marks the unread ones read, so clicking
/// through tabs, or an item left open while scrolled away or in a hidden
/// window, does not read them. New activity from others starts the wait
/// again, and a tab marked unread by hand during the wait stays unread.
pub fn use_read_after_dwell(
    id: ThreadId,
    panel: String,
    keys: Vec<String>,
    activity: Option<Timestamp>,
) {
    let state = use_context::<AppState>();
    let dwell = use_hook(|| Rc::new(RefCell::new(Dwell::default())));
    let waiting = use_hook(|| Rc::new(Cell::new(None::<document::Eval>)));
    let dropped = Rc::clone(&waiting);
    use_drop(move || stop_waiting(&dropped));
    use_effect(use_reactive!(|(keys, activity)| {
        let _ = activity;
        let serial = dwell.borrow_mut().show(keys, &state.hand_unread.peek());
        stop_waiting(&waiting);
        let wait = document::eval(READ_AFTER_DWELL_SCRIPT);
        let _ = wait.send((&panel, READ_DWELL_MS));
        waiting.set(Some(wait));
        let dwell = Rc::clone(&dwell);
        let id = id.clone();
        spawn(async move {
            if !matches!(wait.join::<bool>().await, Ok(true)) {
                return;
            }
            let Some(due) = dwell.borrow().due(serial, &state.hand_unread.peek()) else {
                return;
            };
            let seen = view::unread_activity(
                state
                    .inbox
                    .peek()
                    .threads
                    .iter()
                    .filter(|thread| thread.id == id)
                    .map(AsRef::as_ref),
                |key| due.iter().any(|due| due == key),
            );
            state.mark_read(seen);
        });
    }));
}

/// Ends the pending wait in `waiting`, if any, so its page observers go away
fn stop_waiting(waiting: &Cell<Option<document::Eval>>) {
    if let Some(wait) = waiting.take() {
        let _ = wait.send(());
    }
}

/// Mark read or Mark unread for a work item or a tab, at the pointer.
/// Escape or a click elsewhere closes it.
#[component]
fn ReadMenu() -> Element {
    let state = use_context::<AppState>();
    let Some(menu) = state.menu.read().clone() else {
        return rsx! {};
    };
    let label = if menu.unread {
        "Mark read"
    } else {
        "Mark unread"
    };
    rsx! {
        div {
            class: "fixed inset-0 z-20",
            onclick: move |_| state.close_menu(),
            oncontextmenu: move |event| {
                event.prevent_default();
                state.close_menu();
            },
        }
        div {
            class: "read-menu",
            role: "menu",
            // Stays inside the window near its right and bottom edges: 144px and
            // 40px are the menu's width and height with a small margin
            style: "left: min({menu.x}px, calc(100vw - 144px)); top: min({menu.y}px, calc(100vh - 40px))",
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    state.close_menu();
                }
            },
            button {
                r#type: "button",
                role: "menuitem",
                autofocus: true,
                onclick: move |_| {
                    state.close_menu();
                    if menu.unread {
                        let wanted = |key: &str| menu.contexts.iter().any(|wanted| wanted == key);
                        let seen = view::unread_activity(
                            state.inbox.peek().threads.iter().map(AsRef::as_ref),
                            wanted,
                        );
                        state.mark_read(seen);
                    } else {
                        state.mark_unread(menu.contexts.clone());
                    }
                },
                "{label}"
            }
        }
    }
}

/// Pins the item to the navigator, or unpins it.
#[component]
pub fn PinButton(id: ThreadId) -> Element {
    let state = use_context::<AppState>();
    let pinned_id = id.clone();
    let pinned = use_memo(move || {
        state
            .pins
            .read()
            .as_ref()
            .is_some_and(|pins| pins.contains(&pinned_id))
    })();
    let label = if pinned { "Unpin" } else { "Pin" };
    rsx! {
        button {
            r#type: "button",
            class: "btn-icon btn-label",
            aria_pressed: pinned,
            onclick: move |_| state.toggle_pin(&id),
            Icon { glyph: Glyph::Pin }
            "{label}"
        }
    }
}

/// Snooze, Waiting, and Settle for an unmarked item; Remind, then Resume for
/// a wait set by hand or Snooze, and Settle for a waiting one; Reopen for a
/// snoozed or settled one.
#[component]
pub fn MarkButtons(
    #[props(default)] compact: bool,
    id: ThreadId,
    state: ThreadState,
    waiting: Option<Waiting>,
    asked: bool,
) -> Element {
    let app = use_context::<AppState>();
    if state == ThreadState::Waiting {
        let reminder = waiting.and_then(|waiting| waiting.remind_at);
        let resume_id = id.clone();
        return rsx! {
            if !compact || waiting.is_some() {
                SnoozeMenu {
                    id: id.clone(),
                    menu_id: format!("remind-detail-{id}"),
                    labelled: true,
                    kind: MenuKind::Remind,
                    reminder,
                }
            }
            if waiting.is_some() {
                button {
                    r#type: "button",
                    class: "btn-icon btn-label",
                    onclick: move |_| app.reopen(resume_id.clone()),
                    Icon { glyph: Glyph::Undo }
                    "Resume"
                }
            } else {
                SnoozeMenu {
                    id: id.clone(),
                    menu_id: format!("snooze-detail-{id}"),
                    labelled: true,
                }
            }
            button {
                r#type: "button",
                class: "btn-icon btn-label",
                "data-tip": app.shortcuts.tip("Settle", Command::Settle),
                onclick: move |_| app.settle(id.clone()),
                Icon { glyph: Glyph::Check }
                "Settle"
            }
        };
    }
    if is_marked(state) {
        return rsx! {
            button {
                r#type: "button",
                class: "btn-icon btn-label",
                onclick: move |_| app.reopen(id.clone()),
                Icon { glyph: Glyph::Undo }
                "Reopen"
            }
        };
    }
    rsx! {
        SnoozeMenu {
            id: id.clone(),
            menu_id: format!("snooze-detail-{id}"),
            labelled: true,
        }
        if !compact {
            WaitButton { id: id.clone(), labelled: true, suggested: asked }
        }
        button {
            r#type: "button",
            class: "btn-icon btn-label",
            "data-tip": app.shortcuts.tip("Settle", Command::Settle),
            onclick: move |_| app.settle(id.clone()),
            Icon { glyph: Glyph::Check }
            "Settle"
        }
    }
}

/// Waiting, Snoozed, and Settled under the outline, pinned to the bottom of
/// the window. Each header opens its shelf above the bar, several at a time,
/// and the open shelves scroll in a capped area so the outline stays in view.
/// Search results already list every section, so the shelves hide while a
/// query is open, and a header closes the search. The sync status at the
/// bar's end refreshes on a click and lists sync errors in its tooltip.
#[component]
pub fn Shelves() -> Element {
    let state = use_context::<AppState>();
    let groups = state.groups.read();
    let searching = use_memo(move || state.query.read().is_some())();
    let settled_shown = state.settled_shown;
    let sources = use_memo(move || state.inbox.read().sources.clone());
    let sources = sources.read();
    let sync = view::sync_label(&sources, (state.syncing)(), Timestamp::now());
    let sync_errors = view::sync_errors(&sources);
    let failed = !sync_errors.is_empty();
    let sync_title = if sync_errors.is_empty() {
        "Refresh now".to_owned()
    } else {
        sync_errors
    };
    let shown = match &*state.shelves.read() {
        Some(open) if !searching => Shelf::ALL
            .into_iter()
            .filter(|shelf| open.contains(shelf))
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    let toggles = Shelf::ALL.map(|shelf| (shelf, shown.contains(&shelf)));
    rsx! {
        div { class: "shrink-0 border-t border-border",
            if !shown.is_empty() {
                div {
                    class: "max-h-[38vh] overflow-y-auto",
                    "data-motion-scroll": "",
                    div { class: "work-outline mx-auto w-full max-w-[1100px] px-5",
                        for shelf in shown.iter().copied() {
                            ShelfList {
                                key: "{shelf.key()}",
                                shelf,
                                threads: navigator::shelf_rows(&groups, shelf, &state.listed.read()),
                                settled_shown,
                            }
                        }
                    }
                }
            }
            div { class: "work-outline mx-auto flex w-full max-w-[1100px] flex-wrap items-center gap-x-3 gap-y-1 px-5 py-1.5 text-xs text-muted",
                for (shelf, expanded) in toggles {
                    button {
                        r#type: "button",
                        class: "shelf-toggle",
                        aria_expanded: expanded,
                        aria_controls: if expanded { "shelf-{shelf.key()}" },
                        onclick: move |_| state.press_shelf(shelf),
                        "{shelf.title()}"
                        span { class: "tabular-nums", "{groups.shelf(shelf).len()}" }
                        span { class: "chevron",
                            Icon { glyph: Glyph::ChevronRight }
                        }
                    }
                }
                if let Some(sync) = sync {
                    button {
                        r#type: "button",
                        class: "btn-text ml-auto min-w-0",
                        class: if failed { "text-text" },
                        "data-tip": "{sync_title}",
                        disabled: (state.syncing)(),
                        onclick: move |_| state.refresh(),
                        Icon { glyph: Glyph::Refresh }
                        span { class: "truncate", "{sync}" }
                    }
                }
            }
        }
    }
}

/// One open shelf: its name, then its items as the outline lists them.
/// Settled lists its most recent items a page at a time.
#[component]
fn ShelfList(shelf: Shelf, threads: Vec<Arc<Thread>>, settled_shown: Signal<usize>) -> Element {
    let limit = if shelf == Shelf::Settled {
        settled_shown()
    } else {
        usize::MAX
    };
    let hidden = threads.len().saturating_sub(limit);
    let more = hidden.min(SETTLED_PAGE);
    let mut settled_shown = settled_shown;
    rsx! {
        section {
            id: "shelf-{shelf.key()}",
            class: "fade-in pb-1",
            aria_label: shelf.title(),
            h2 { class: "px-1 pt-2 pb-0.5 text-xs font-medium text-muted", "{shelf.title()}" }
            ul { class: "relative", "data-motion-list": "shelf-{shelf.key()}",
                for thread in threads.iter().take(limit) {
                    WorkItem { key: "{thread.id}", thread: Arc::clone(thread) }
                }
            }
            if threads.is_empty() {
                p { class: "px-1 py-2 text-muted", "Nothing here." }
            }
            if more > 0 {
                button {
                    r#type: "button",
                    class: "btn-text my-1 text-xs",
                    onclick: move |_| settled_shown += SETTLED_PAGE,
                    span { class: "inline-flex rotate-90",
                        Icon { glyph: Glyph::ChevronRight }
                    }
                    "Show {more} more"
                }
            }
        }
    }
}

/// Offers Undo for a few seconds after work is put away, above the shelf
/// bar, and says what brings it back.
#[component]
fn UndoToast() -> Element {
    let state = use_context::<AppState>();
    let toast = state.toast.read();
    rsx! {
        div {
            class: "toast fixed right-4 bottom-14 z-10 max-[550px]:bottom-20 flex w-[min(360px,calc(100%-32px))] items-center gap-2 rounded-[10px] border border-control-hover bg-control px-2.5 py-2 shadow-[0_14px_32px_-18px_rgba(0,0,0,0.75)]",
            role: "status",
            "data-visible": toast.visible.then_some(""),
            span { class: "flex min-w-0 flex-1 flex-col",
                span { class: "truncate", "{toast.text}" }
                if let Some(returns) = toast.returns {
                    span { class: "truncate text-xs text-muted", "{returns}" }
                }
            }
            button {
                r#type: "button",
                class: "btn-text font-medium text-link hover:text-link",
                onclick: move |_| state.undo(),
                "Undo"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{Checks, Context, PrRole, StatusCategory, TicketKey},
        fixtures::builders,
        ui::{
            shortcuts::run::{Focused, Place},
            tests::Screen,
        },
    };
    use claims::assert_some;

    fn review() -> Thread {
        let title = "ORB-2184: Let support update a signed agreement";
        let at = Timestamp::now();
        let mut pr = builders::pull_request(("agreements", 525), title, builders::elza(), at);
        pr.role = PrRole::Reviewer { requested: false };
        pr.ticket = TicketKey::parse("ORB-2184");
        pr.description = "*Summary*\n\nSupport staff can now save changes to a signed agreement.\n\n*Notes*\nExisting approvals stay valid.".to_owned();
        pr.unanswered = vec![builders::message(
            &builders::dace(),
            "Can you check the validation?",
            at,
        )];
        builders::thread(
            ThreadId::for_pull_request(&pr.repo, pr.number),
            title,
            None,
            vec![builders::theirs(Context::PullRequest(pr))],
            ThreadState::Waiting,
        )
    }

    fn outline(html: &str) -> &str {
        let (_, main) = assert_some!(html.split_once("<main"));
        assert_some!(main.split_once("</main>")).0
    }

    #[test]
    fn snooze_from_an_expanded_review_row_opens_the_visible_menu() {
        let mut thread = review();
        thread.state = ThreadState::Todo;
        let id = thread.id.clone();
        let on_row = Focused {
            item: Some(id.clone()),
            place: Place::Row,
            ..Focused::default()
        };
        let mut screen = Screen::start(vec![thread]);
        let html = screen.after(|state| {
            state.show(Section::Reviews);
            state.run(Command::ToggleItem, &on_row);
        });
        let (_, footer) = assert_some!(outline(&html).split_once("review-footer"));
        assert!(!footer.contains("Waiting"));
        let html = screen.after(|state| state.run(Command::Snooze, &on_row));
        assert!(outline(&html).contains(&format!(r#"id="snooze-detail-{id}-0""#)));
        screen.after(AppState::close_snooze_menu);
        let html = screen.after(|state| state.run(Command::MyWork, &on_row));
        assert!(outline(&html).contains("My work"));
    }

    #[test]
    fn review_keeps_the_reminder_visible_when_opened() {
        let mut thread = review();
        let id = thread.id.clone();
        thread.waiting = Some(Waiting {
            at: thread.updated_at,
            remind_at: Some(thread.updated_at),
        });
        let mut screen = Screen::start(vec![thread]);
        let html = screen.after(|state| {
            state.show(Section::Reviews);
            state.open(id);
        });
        assert!(outline(&html).contains("Remind "));
        assert!(outline(&html).contains("Resume"));
    }

    #[test]
    fn reviews_prefers_the_pr_until_the_user_selects_a_linked_tab() {
        let mut thread = review();
        let ticket = builders::ticket(
            &assert_some!(TicketKey::parse("ORB-2184")),
            "Agreement changes",
            ("In progress", StatusCategory::InProgress),
            thread.updated_at,
        );
        let key = ticket.key();
        let id = thread.id.clone();
        thread.contexts.insert(0, builders::mine(ticket));
        let mut screen = Screen::start(vec![thread]);
        let html = screen.after(|state| {
            state.show(Section::Reviews);
            state.open(id.clone());
        });
        assert!(outline(&html).contains("Can you check the validation?"));
        let html = screen.after(|state| state.choose_tab(id, key));
        assert!(outline(&html).contains("Agreement changes"));
        assert!(!outline(&html).contains("Can you check the validation?"));
    }

    #[test]
    fn review_keeps_the_request_visible_while_the_description_is_folded() {
        let mut thread = review();
        let id = thread.id.clone();
        let key = thread.contexts[0].context.key();
        let mut screen = Screen::start(vec![thread.clone()]);
        let html = screen.after(|state| {
            state.show(Section::Reviews);
            state.open(id);
        });
        let main = outline(&html);
        assert_eq!(main.matches("Let support update").count(), 1);
        assert_eq!(main.matches("ORB-2184").count(), 1);
        assert!(main.contains("agreements #525"));
        assert!(main.contains("Checks passed"));
        assert!(main.contains("Review pending"));
        assert!(main.contains("Support staff can now"));
        assert!(main.contains("Show full description"));
        assert!(!main.contains("Existing approvals"));
        assert!(main.contains("Can you check the validation?"));

        let html = screen.after(|mut state| {
            state.unfolded.write().insert(key);
        });
        assert!(outline(&html).contains("Existing approvals"));
        let Context::PullRequest(pr) = &mut thread.contexts[0].context else {
            panic!("expected a review");
        };
        pr.role = PrRole::Reviewer { requested: true };
        pr.checks = Checks::Failing;
        let html = screen.sync(vec![thread]);
        assert!(outline(&html).contains("Checks failing"));
        assert!(outline(&html).contains("Review requested"));
    }

    #[test]
    fn review_folds_a_long_code_example_away_from_the_comments() {
        let mut thread = review();
        let Context::PullRequest(pr) = &mut thread.contexts[0].context else {
            panic!("expected a review");
        };
        pr.description = format!(
            "Retries the save.\n\n```\n{}```\n\nExisting approvals stay valid.",
            "example_call();\n".repeat(100)
        );
        let id = thread.id.clone();
        let key = thread.contexts[0].context.key();
        let mut screen = Screen::start(vec![thread]);
        let html = screen.after(|state| {
            state.show(Section::Reviews);
            state.open(id);
        });
        let main = outline(&html);
        assert!(main.contains("Retries the save."));
        assert!(!main.contains("example_call"));
        assert!(main.contains("Show full description"));
        assert!(main.contains("Can you check the validation?"));

        let html = screen.after(|mut state| {
            state.unfolded.write().insert(key);
        });
        let main = outline(&html);
        assert_eq!(main.matches("example_call").count(), 100);
        assert!(main.contains("Existing approvals stay valid."));
        assert!(main.contains("Show less"));
    }
}
