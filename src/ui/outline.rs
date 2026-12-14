//! The user's work as one outline. Items expand in place, several at a time,
//! with a tab per context; the sections other than the inbox sit behind
//! switches in the header and footer.

use crate::{
    domain::{Thread, ThreadId, ThreadState},
    ui::{
        AppState, Standup,
        detail::{Composer, ContextPanel, StandupPanel},
        icons::{Glyph, Icon},
        time, use_replay,
        view::{self, Groups, Section, Tab},
    },
};
use dioxus::prelude::*;
use jiff::{Timestamp, tz::TimeZone};
use std::{cmp::Reverse, sync::Arc};

/// Focuses the element whose id it receives, for arrow keys between tabs.
const FOCUS_SCRIPT: &str = "document.getElementById(await dioxus.recv())?.focus(); return true;";

#[component]
pub fn Outline() -> Element {
    let state = use_context::<AppState>();
    // Two-stage memo: a refresh that only updates sync_states reuses the same
    // Arc<[Arc<Thread>]> pointer, skipping Groups::of and the re-render.
    let threads = use_memo(move || Arc::clone(&state.inbox.read().threads));
    let groups = use_memo(move || Groups::of(&threads.read()));
    let groups = groups.read();
    let section = (state.section)();
    let query = state
        .query
        .read()
        .clone()
        .filter(|query| !query.trim().is_empty());
    let shown: Vec<Arc<Thread>> = query.as_deref().map_or_else(
        || groups.section(section).to_vec(),
        |query| {
            let mut found: Vec<Arc<Thread>> = threads
                .read()
                .iter()
                .filter(|thread| view::matches(thread, query))
                .cloned()
                .collect();
            found.sort_by_key(|thread| Reverse(thread.updated_at));
            found
        },
    );
    let fresh: Vec<bool> = {
        let seen = state.todo_seen.read();
        shown
            .iter()
            .map(|thread| {
                thread.state == ThreadState::Todo
                    && seen.as_ref().is_some_and(|seen| seen.is_unopened(thread))
            })
            .collect()
    };
    let (title, list_id) = match &query {
        Some(_) => ("Results", "results"),
        None => (section.title(), section.title()),
    };
    let count = shown.len();
    let pop = use_replay(count).class("pop-a", "pop-b");
    let empty = match (&query, section) {
        (Some(_), _) => "No matching work",
        (None, Section::Inbox) => "Nothing needs you.",
        (None, _) => "Nothing here.",
    };
    rsx! {
        div { class: "work-outline mx-auto w-full max-w-[1100px] px-5 pt-3",
            Header {
                title,
                count,
                pop,
                searching: query.is_some(),
                todo: groups.todo.clone(),
            }
            SearchBar {}
            Notices {}
            if *state.standup.read() != Standup::Closed {
                StandupPanel { standup: state.standup.read().clone() }
            }
            if (state.composing)() {
                div { class: "mb-3 flex px-1",
                    Composer { target: None }
                }
            }
            // A one-item keyed list, so switching sections mounts a new list
            // that the row motion treats as fresh instead of animating every
            // row out and in.
            for id in std::iter::once(list_id) {
                ul {
                    key: "{id}",
                    class: "relative",
                    "data-motion-list": "{id}",
                    for (thread, fresh) in shown.iter().zip(fresh.iter()) {
                        WorkItem {
                            key: "{thread.id}",
                            thread: Arc::clone(thread),
                            fresh: *fresh,
                        }
                    }
                }
            }
            if shown.is_empty() {
                p { class: "px-1 py-6 text-muted", "{empty}" }
            }
            Footer {
                waiting: groups.waiting.len(),
                snoozed: groups.snoozed.len(),
                settled: groups.settled.len(),
            }
            UndoToast {}
        }
    }
}

/// The section's title and count, the switch to Todo or back, and the tools.
#[component]
fn Header(
    title: &'static str,
    count: usize,
    pop: &'static str,
    searching: bool,
    todo: Vec<Arc<Thread>>,
) -> Element {
    let state = use_context::<AppState>();
    let section = (state.section)();
    let new_count = {
        let seen = state.todo_seen.read();
        todo.iter()
            .filter(|thread| seen.as_ref().is_some_and(|seen| seen.is_new(thread)))
            .count()
    };
    let todo_ids: Vec<ThreadId> = todo.iter().map(|thread| thread.id.clone()).collect();
    let drafting = *state.standup.read() == Standup::Drafting;
    let standup_label = if drafting {
        "Drafting standup…"
    } else {
        "Draft standup"
    };
    let away = searching || section != Section::Inbox;
    rsx! {
        header { class: "flex items-center gap-2.5 px-1 pb-3",
            h1 { class: "text-[19px] font-[620] tracking-[-0.5px] text-text", "{title}" }
            span { class: "text-xs text-muted {pop}", "{count}" }
            div { class: "ml-auto flex items-center gap-1",
                if away {
                    button {
                        r#type: "button",
                        class: "btn-text",
                        onclick: move |_| state.show(Section::Inbox),
                        "My work"
                    }
                } else if !todo_ids.is_empty() {
                    button {
                        r#type: "button",
                        class: "btn-text",
                        class: if new_count > 0 { "new-count text-blue hover:text-blue" },
                        onclick: move |_| {
                            state.show(Section::Todo);
                            state.open_todo(&todo_ids);
                        },
                        if new_count > 0 {
                            "{new_count} new"
                        } else {
                            "Todo {todo_ids.len()}"
                        }
                    }
                }
                button {
                    r#type: "button",
                    class: "btn-icon",
                    "data-tip": standup_label,
                    "data-tip-side": "bottom",
                    aria_label: standup_label,
                    disabled: drafting,
                    onclick: move |_| state.draft_standup(),
                    Icon { glyph: Glyph::Standup }
                }
                button {
                    r#type: "button",
                    class: "btn-icon",
                    "data-tip": "New note",
                    "data-tip-side": "bottom",
                    aria_label: "New note",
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
                    "data-tip": "Search",
                    "data-tip-side": "bottom",
                    aria_label: "Search work",
                    aria_pressed: state.query.read().is_some(),
                    onclick: move |_| state.toggle_search(),
                    Icon { glyph: Glyph::Search }
                }
            }
        }
    }
}

/// Filters every section by title, key, person, or text. Escape closes it.
#[component]
fn SearchBar() -> Element {
    let state = use_context::<AppState>();
    let Some(query) = state.query.read().clone() else {
        return rsx! {};
    };
    rsx! {
        div { class: "mb-2 flex items-center gap-2 px-1 text-muted",
            Icon { glyph: Glyph::Search }
            input {
                class: "min-w-0 flex-1 bg-transparent py-1 text-text outline-none placeholder:text-muted",
                aria_label: "Find work",
                placeholder: "Find work, tickets or people",
                autofocus: true,
                value: "{query}",
                oninput: move |event| {
                    let mut query = state.query;
                    query.set(Some(event.value()));
                },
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
            if let Some(notice) = notice {
                p { class: "text-text", "{notice}" }
            }
        }
    }
}

/// A work item: one dense line that expands in place into its contexts.
#[component]
fn WorkItem(thread: Arc<Thread>, fresh: bool) -> Element {
    let state = use_context::<AppState>();
    let expanded_id = thread.id.clone();
    // Rows are keyed by thread id, so a memo per row means expanding one item
    // re-renders only that row.
    let expanded = use_memo(move || state.expanded.read().contains(&expanded_id))();
    let now = Timestamp::now();
    let next = view::next_step(&thread, now, &TimeZone::system());
    let age = time::age(thread.updated_at, now);
    let key = view::key(&thread);
    let icons = view::row_icons(&thread);
    let detail_id = format!("work-{}", thread.id);
    let toggle_id = thread.id.clone();
    rsx! {
        li { class: "work-item",
            div { class: "work-line",
                button {
                    r#type: "button",
                    class: "work-toggle",
                    aria_expanded: expanded,
                    aria_controls: "{detail_id}",
                    onclick: move |_| state.toggle(&toggle_id),
                    span { class: "chevron work-chevron",
                        Icon { glyph: Glyph::ChevronRight }
                    }
                    span { class: "work-title",
                        if fresh {
                            span { class: "new-dot", "aria-hidden": "true" }
                            span { class: "sr-only", "New: " }
                        }
                        "{thread.title}"
                    }
                    if let Some(key) = key {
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
                    if let Some(next) = next {
                        span {
                            class: "work-next",
                            class: if next.mine { "text-blue" } else { "text-muted" },
                            "{next.text}"
                        }
                    }
                    span { class: "work-age", "{age}" }
                }
                RowActions { id: thread.id.clone(), state: thread.state }
            }
            if expanded {
                Detail { id: detail_id.clone(), thread }
            }
        }
    }
}

/// Snooze and Settle on hover or focus, or Back to inbox for a snoozed or
/// settled item.
#[component]
fn RowActions(id: ThreadId, state: ThreadState) -> Element {
    let app = use_context::<AppState>();
    if is_marked(state) {
        return rsx! {
            span { class: "row-actions",
                button {
                    r#type: "button",
                    class: "btn-icon",
                    "data-tip": "Back to inbox",
                    aria_label: "Back to inbox",
                    onclick: move |_| app.reopen(id.clone()),
                    Icon { glyph: Glyph::Undo }
                }
            }
        };
    }
    let snooze_id = id.clone();
    rsx! {
        span { class: "row-actions",
            button {
                r#type: "button",
                class: "btn-icon",
                "data-tip": "Snooze until tomorrow",
                aria_label: "Snooze until tomorrow",
                onclick: move |_| app.snooze(snooze_id.clone()),
                Icon { glyph: Glyph::Clock }
            }
            button {
                r#type: "button",
                class: "btn-icon btn-label",
                onclick: move |_| app.settle(id.clone()),
                Icon { glyph: Glyph::Check }
                "Settle"
            }
        }
    }
}

const fn is_marked(state: ThreadState) -> bool {
    matches!(
        state,
        ThreadState::Snoozed { .. } | ThreadState::Settled { .. }
    )
}

/// An expanded item: tabs when it has more than one source, the open tab's
/// conversation, and a note composer with Snooze and Settle.
#[component]
fn Detail(id: String, thread: Arc<Thread>) -> Element {
    let state = use_context::<AppState>();
    let chosen_for = thread.id.clone();
    let chosen = use_memo(move || state.tabs.read().get(&chosen_for).cloned())();
    let tabs = view::tabs(&thread);
    let active = view::active_tab(&thread, &tabs, chosen.as_deref());
    let multi = tabs.len() > 1;
    let tab_id = |tab: &Tab| format!("tab-{}-{}", thread.id, tab.key);
    let active_tab = tabs.get(active);
    let labelled_by = active_tab.filter(|_| multi).map(tab_id);
    let contexts: Vec<usize> = active_tab.map_or_else(Vec::new, |tab| tab.contexts.clone());
    let tab_ids: Vec<(String, String)> = tabs
        .iter()
        .map(|tab| (tab.key.clone(), tab_id(tab)))
        .collect();
    rsx! {
        div { id: "{id}", class: "work-detail",
            if multi {
                div {
                    role: "tablist",
                    aria_label: "{thread.title}",
                    class: "work-tabs",
                    for (index, tab) in tabs.iter().enumerate() {
                        TabButton {
                            key: "{tab.key}",
                            thread: thread.id.clone(),
                            tab: tab.clone(),
                            dom_id: tab_id(tab),
                            panel: format!("{id}-panel"),
                            selected: index == active,
                            index,
                            all: tab_ids.clone(),
                        }
                    }
                }
            }
            div {
                id: "{id}-panel",
                class: "work-panel",
                role: if multi { "tabpanel" },
                aria_labelledby: labelled_by,
                for index in contexts {
                    if let Some(context) = thread.contexts.get(index) {
                        ContextPanel {
                            key: "{view::context_key(&context.context)}",
                            context: context.context.clone(),
                            turn: context.turn,
                            action: view::context_action(&context.context, &thread.actions).cloned(),
                            show_icon: !multi,
                        }
                    }
                }
            }
            div { class: "flex flex-wrap items-center gap-2 pt-4",
                Composer { key: "{thread.id}", target: Some(thread.id.clone()) }
                span { class: "flex items-center gap-0.5",
                    MarkButtons { id: thread.id.clone(), state: thread.state }
                }
            }
        }
    }
}

/// One tab. Arrow keys, Home, and End move between tabs and open them.
#[component]
fn TabButton(
    thread: ThreadId,
    tab: Tab,
    dom_id: String,
    panel: String,
    selected: bool,
    index: usize,
    all: Vec<(String, String)>,
) -> Element {
    let state = use_context::<AppState>();
    let click_thread = thread.clone();
    let click_key = tab.key.clone();
    rsx! {
        button {
            r#type: "button",
            role: "tab",
            id: "{dom_id}",
            class: "work-tab",
            aria_selected: selected,
            aria_controls: "{panel}",
            tabindex: if selected { "0" } else { "-1" },
            onclick: move |_| state.choose_tab(click_thread.clone(), click_key.clone()),
            onkeydown: move |event| {
                let last = all.len().saturating_sub(1);
                let target = match event.key() {
                    Key::ArrowRight if index >= last => 0,
                    Key::ArrowRight => index.saturating_add(1),
                    Key::ArrowLeft if index == 0 => last,
                    Key::ArrowLeft => index.saturating_sub(1),
                    Key::Home => 0,
                    Key::End => last,
                    _ => return,
                };
                event.prevent_default();
                let Some((key, dom_id)) = all.get(target).cloned() else {
                    return;
                };
                state.choose_tab(thread.clone(), key);
                spawn(async move {
                    let eval = document::eval(FOCUS_SCRIPT);
                    let _ = eval.send(dom_id);
                    let _ = eval.join::<bool>().await;
                });
            },
            span { class: "{tab.icon.app_class()}",
                Icon { glyph: tab.icon.into() }
            }
            "{tab.label}"
            if tab.done {
                span { class: "work-tab-done text-ok",
                    Icon { glyph: Glyph::Check }
                }
            }
        }
    }
}

/// Snooze and Settle for an unmarked item; Reopen for a snoozed or settled one.
#[component]
fn MarkButtons(id: ThreadId, state: ThreadState) -> Element {
    let app = use_context::<AppState>();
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
    let snooze_id = id.clone();
    rsx! {
        button {
            r#type: "button",
            class: "btn-icon btn-label",
            onclick: move |_| app.snooze(snooze_id.clone()),
            Icon { glyph: Glyph::Clock }
            "Snooze"
        }
        button {
            r#type: "button",
            class: "btn-icon btn-label",
            onclick: move |_| app.settle(id.clone()),
            Icon { glyph: Glyph::Check }
            "Settle"
        }
    }
}

/// Switches to the secondary sections, and the sync status that refreshes on
/// a click and lists sync errors in its tooltip.
#[component]
fn Footer(waiting: usize, snoozed: usize, settled: usize) -> Element {
    let state = use_context::<AppState>();
    let sources = use_memo(move || state.inbox.read().sources.clone());
    let section = (state.section)();
    let searching = state.query.read().is_some();
    let sources = sources.read();
    let sync = view::sync_label(&sources, (state.syncing)(), Timestamp::now());
    let sync_errors = view::sync_errors(&sources);
    let failed = !sync_errors.is_empty();
    let sync_title = if sync_errors.is_empty() {
        "Refresh now".to_owned()
    } else {
        sync_errors
    };
    let switches = [
        (Section::Waiting, waiting),
        (Section::Snoozed, snoozed),
        (Section::Settled, settled),
    ];
    rsx! {
        footer { class: "sticky bottom-0 mt-4 flex flex-wrap items-center gap-x-4 gap-y-1 bg-canvas px-1 pt-2 pb-3 text-xs text-muted",
            for (target, count) in switches {
                button {
                    r#type: "button",
                    class: "btn-text",
                    class: if !searching && section == target { "text-text" },
                    aria_pressed: !searching && section == target,
                    onclick: move |_| {
                        let back = !searching && section == target;
                        state.show(if back { Section::Inbox } else { target });
                    },
                    "{target.title()} {count}"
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

/// Offers Undo for a few seconds after a snooze or settle.
#[component]
fn UndoToast() -> Element {
    let state = use_context::<AppState>();
    let toast = state.toast.read();
    rsx! {
        div {
            class: "toast fixed right-4 bottom-4 z-10 flex w-[min(360px,calc(100%-32px))] items-center gap-2 rounded-[10px] border border-control-hover bg-control px-2.5 py-2 shadow-[0_14px_32px_-18px_rgba(0,0,0,0.75)]",
            role: "status",
            "data-visible": toast.visible.then_some(""),
            span { class: "min-w-0 flex-1 truncate", "{toast.text}" }
            button {
                r#type: "button",
                class: "btn-text font-medium text-link hover:text-link",
                onclick: move |_| state.undo(),
                "Undo"
            }
        }
    }
}
