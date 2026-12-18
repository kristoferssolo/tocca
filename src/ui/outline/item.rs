//! Work item rows and their expanded in-place detail panels.

use crate::{
    domain::{Thread, ThreadId, ThreadState},
    ui::{
        AppState,
        detail::{AddTicketForm, Composer, ContextPanel},
        icons::{Glyph, Icon},
        outline::{
            actions::{
                MarkButtons, PinButton, RowActions, StartButton, StartFailure, WaitButton,
                is_marked,
            },
            read::use_read_after_dwell,
            tabs::{TabButton, TabDrag, tab_id},
        },
        shortcuts::keymap::Command,
        snooze::{MenuKind, SnoozeMenu},
        time,
        view::{self, StartKind, Tab},
    },
};
use dioxus::prelude::*;
use jiff::{Timestamp, tz::TimeZone};
use std::sync::Arc;

/// The line of item `id`, which holds the keyboard focus while keys move
/// between items
pub fn row_id(id: &ThreadId) -> String {
    format!("row-{id}")
}

/// A work item: one dense line that expands in place into its contexts.
#[component]
pub(super) fn WorkItem(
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
    let has_wait_or_mark = thread.waiting.is_some() || is_marked(thread.state);
    let (next, age, key, icons, blocked) = if reading.is_none() {
        let now = Timestamp::now();
        let next = if has_wait_or_mark {
            view::next_step(&thread, now, &TimeZone::system())
        } else {
            view::next_step(&thread, now, &TimeZone::UTC)
        };
        (
            next,
            Some(time::age(thread.updated_at, now)),
            view::key(&thread),
            view::row_icons(&thread),
            view::thread_blocked_by(&thread),
        )
    } else if has_wait_or_mark {
        (
            view::next_step(&thread, Timestamp::now(), &TimeZone::system()),
            None,
            None,
            Vec::new(),
            None,
        )
    } else {
        (None, None, None, Vec::new(), None)
    };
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
                        if let Some(age) = &age {
                            span { class: "work-age", "{age}" }
                        }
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
    let multi = resting.len() > 1;
    // The open tab comes from the saved order, so a drag never switches it.
    let active_index = view::active_tab(&thread, &resting, chosen.as_deref(), reviews);
    let (tabs, active, resting_keys) = if multi {
        let resting_keys = resting
            .iter()
            .map(|tab| tab.key.clone())
            .collect::<Vec<_>>();
        let active_key = resting.get(active_index).map(|tab| tab.key.clone());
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
        (tabs, active, resting_keys)
    } else {
        (resting, active_index, Vec::new())
    };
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
    let (tab_ids, saved_order) = if multi {
        (
            tabs.iter()
                .map(|tab| (tab.key.clone(), tab_id(tab)))
                .collect::<Arc<[_]>>(),
            saved.map(Arc::from),
        )
    } else {
        (Arc::from([]), None)
    };
    let start = view::start_kind(&thread);
    let adding = use_signal(|| false);
    let shown_contexts = active_tab.map_or_default(|tab| tab.contexts.clone());
    let shown_keys = view::readable_keys(&thread, shown_contexts.iter().copied());
    let activity = view::latest_activity(&thread, &shown_contexts);
    use_read_after_dwell(
        thread.id.clone(),
        format!("{id}-panel"),
        shown_keys,
        activity,
    );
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
                AddTicketButton { multi, adding }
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
                        AddTicketButton { multi, adding }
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
                            AddTicketButton { multi, adding }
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

#[component]
fn AddTicketButton(multi: bool, mut adding: Signal<bool>) -> Element {
    rsx! {
        button {
            r#type: "button",
            class: if multi { "work-tab work-tab-add" } else { "btn-text text-xs" },
            aria_expanded: if adding() { "true" } else { "false" },
            onclick: move |_| adding.toggle(),
            "Add ticket…"
        }
    }
}
