//! The thread list: the user's moves on top, the other states collapsed below.

use crate::{
    api::SourceStatus,
    domain::{Thread, ThreadId, ThreadState},
    ui::{
        AppState, Standup,
        badge::{Badge, BadgeMark},
        icons::{Glyph, Icon},
        time,
        view::{self, Groups},
    },
};
use dioxus::prelude::*;
use jiff::{Timestamp, tz::TimeZone};
use std::sync::Arc;

#[derive(Clone, PartialEq, Eq)]
struct StatusSnapshot {
    sources: Vec<SourceStatus>,
    setup: Vec<String>,
    fixtures: bool,
}

#[component]
pub fn Sidebar() -> Element {
    let state = use_context::<AppState>();
    // Two-stage memo: a refresh that only updates sync_states reuses the same
    // Arc<[Arc<Thread>]> pointer, skipping Groups::of and Sidebar re-renders.
    let threads = use_memo(move || Arc::clone(&state.inbox.read().threads));
    let groups = use_memo(move || Groups::of(&threads.read()));
    let groups = groups.read();
    let drafting = *state.standup.read() == Standup::Drafting;
    let standup_label = if drafting {
        "Drafting standup…"
    } else {
        "Draft standup"
    };
    rsx! {
        nav {
            aria_label: "Threads",
            class: "flex w-[280px] shrink-0 flex-col p-2",
            div { class: "flex items-center gap-2 px-2.5 pt-1 pb-2",
                span { class: "font-semibold text-white", "Inbox" }
                span { class: "text-muted", "{groups.inbox.len()}" }
                button {
                    r#type: "button",
                    class: "btn-icon ml-auto",
                    title: standup_label,
                    aria_label: standup_label,
                    disabled: drafting,
                    onclick: move |_| state.draft_standup(),
                    Icon { glyph: Glyph::Standup }
                }
                button {
                    r#type: "button",
                    class: "btn-icon",
                    title: "New note",
                    aria_label: "New note",
                    onclick: move |_| state.select(None),
                    Icon { glyph: Glyph::Plus }
                }
            }
            ul { class: "min-h-0 flex-1 overflow-y-auto",
                for thread in &groups.inbox {
                    ThreadRow { key: "{thread.id}", thread: Arc::clone(thread) }
                }
            }
            div { class: "max-h-[45%] shrink-0 overflow-y-auto",
                Group {
                    name: "Waiting",
                    glyph: Glyph::Hourglass,
                    threads: groups.waiting.clone(),
                }
                Group {
                    name: "Snoozed",
                    glyph: Glyph::Clock,
                    threads: groups.snoozed.clone(),
                }
                Group {
                    name: "Settled",
                    glyph: Glyph::Check,
                    threads: groups.settled.clone(),
                }
            }
            Status {}
        }
    }
}

/// Setup problems, the last failed request, and sync status.
#[component]
fn Status() -> Element {
    let state = use_context::<AppState>();
    let status = use_memo(move || {
        let inbox = state.inbox.read();
        StatusSnapshot {
            sources: inbox.sources.clone(),
            setup: inbox.setup.clone(),
            fixtures: inbox.fixtures,
        }
    });
    let info = status.read();
    let sync = view::sync_label(&info.sources, (state.syncing)(), Timestamp::now());
    let sync_errors = view::sync_errors(&info.sources);
    let sync_title = if sync_errors.is_empty() {
        "Refresh now".to_owned()
    } else {
        sync_errors
    };
    rsx! {
        div { class: "px-2.5 pt-2 text-muted",
            if info.fixtures {
                p { "Fixture data. Changes are disabled." }
            }
            for line in info.setup.iter() {
                p { key: "{line}", "{line}" }
            }
            if let Some(notice) = state.notice.read().as_ref() {
                p { class: "text-white", "{notice}" }
            }
        }
        div { class: "flex items-center gap-2 px-2.5 pt-2 pb-0.5",
            if let Some(sync) = sync {
                button {
                    r#type: "button",
                    class: "btn-text min-w-0 truncate",
                    title: "{sync_title}",
                    disabled: (state.syncing)(),
                    onclick: move |_| state.refresh(),
                    "{sync}"
                }
            }
        }
    }
}

/// A three-line inbox row. Hovering or focusing it swaps the age for the
/// Snooze and Settle buttons.
#[component]
fn ThreadRow(thread: Arc<Thread>) -> Element {
    let state = use_context::<AppState>();
    let selected_id = thread.id.clone();
    // Each row is keyed by thread.id, so isolating selection in a memo means
    // switching threads re-renders only the old and new selected rows.
    let selected = use_memo(move || state.selected.read().as_ref() == Some(&selected_id));
    let selected = selected();
    let subject = view::subject(&thread);
    let icons = view::row_icons(&thread);
    let age = time::age(thread.updated_at, Timestamp::now());
    let project = thread.project.clone().unwrap_or_else(|| "Note".to_owned());
    let id = thread.id.clone();
    let key_id = thread.id.clone();
    rsx! {
        li {
            class: "group cursor-pointer rounded-[10px] px-2.5 py-[9px]",
            class: if selected { "bg-selected" } else { "hover:bg-raised" },
            role: "button",
            tabindex: "0",
            aria_current: selected,
            onclick: move |_| state.select(Some(id.clone())),
            onkeydown: move |event| {
                if event.key() == Key::Enter {
                    state.select(Some(key_id.clone()));
                }
            },
            div { class: "relative flex h-5 items-center gap-2 text-muted",
                BadgeMark { badge: Badge::for_thread(&thread) }
                span { class: "truncate", "{project}" }
                span { class: "ml-auto group-focus-within:invisible group-hover:invisible",
                    "{age}"
                }
                span { class: "invisible absolute -top-0.5 -right-1 group-focus-within:visible group-hover:visible",
                    MarkButtons { id: thread.id.clone(), state: thread.state }
                }
            }
            div { class: "my-[3px] truncate text-sm font-medium text-white", "{thread.title}" }
            div { class: "flex items-center gap-2 text-muted",
                if let Some(key) = subject.key {
                    span { class: "font-mono text-xs", "{key}" }
                }
                if let Some(person) = subject.person {
                    span { class: "truncate", "{person}" }
                }
                span { class: "ml-auto flex items-center gap-2",
                    for icon in icons {
                        span {
                            class: if icon.mine { "text-text" } else { "text-faint" },
                            title: "{icon.label}",
                            Icon { glyph: icon.icon.into() }
                        }
                    }
                }
            }
        }
    }
}

/// A collapsed section with its count; open, it lists titles and times.
#[component]
fn Group(name: &'static str, glyph: Glyph, threads: Vec<Arc<Thread>>) -> Element {
    let mut open = use_signal(|| false);
    let is_open = open();
    let count = threads.len();
    rsx! {
        button {
            r#type: "button",
            class: "flex w-full items-center gap-2 rounded-lg px-2.5 py-[5px] hover:text-text",
            class: if is_open { "text-text" } else { "text-muted" },
            aria_expanded: is_open,
            onclick: move |_| open.toggle(),
            Icon { glyph }
            "{name}"
            span { class: "ml-auto", "{count}" }
        }
        if is_open {
            {
                let now = Timestamp::now();
                let zone = TimeZone::system();
                rsx! {
                    ul {
                        for thread in threads {
                            GroupRow {
                                key: "{thread.id}",
                                label: view::group_label(&thread, now, &zone),
                                thread,
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn GroupRow(thread: Arc<Thread>, label: String) -> Element {
    let state = use_context::<AppState>();
    let selected_id = thread.id.clone();
    let selected = use_memo(move || state.selected.read().as_ref() == Some(&selected_id));
    let selected = selected();
    let id = thread.id.clone();
    let key_id = thread.id.clone();
    rsx! {
        li {
            class: "flex cursor-pointer items-center gap-2 rounded-lg py-[3px] pr-2.5 pl-8 hover:text-text",
            class: if selected { "bg-selected text-text" } else { "text-muted" },
            role: "button",
            tabindex: "0",
            aria_current: selected,
            onclick: move |_| state.select(Some(id.clone())),
            onkeydown: move |event| {
                if event.key() == Key::Enter {
                    state.select(Some(key_id.clone()));
                }
            },
            span { class: "min-w-0 flex-1 truncate", "{thread.title}" }
            span { "{label}" }
        }
    }
}

/// Snooze and Settle for an unmarked thread; Reopen for a snoozed or settled
/// one. Clicks stop here so they do not also select the row.
#[component]
pub fn MarkButtons(id: ThreadId, state: ThreadState) -> Element {
    let app = use_context::<AppState>();
    if matches!(
        state,
        ThreadState::Snoozed { .. } | ThreadState::Settled { .. }
    ) {
        return rsx! {
            button {
                r#type: "button",
                class: "btn-text",
                onclick: move |event| {
                    event.stop_propagation();
                    app.reopen(id.clone());
                },
                "Reopen"
            }
        };
    }
    let snooze_id = id.clone();
    rsx! {
        span { class: "flex items-center gap-0.5",
            button {
                r#type: "button",
                class: "btn-icon",
                title: "Snooze until tomorrow",
                aria_label: "Snooze until tomorrow",
                onclick: move |event| {
                    event.stop_propagation();
                    app.snooze(snooze_id.clone());
                },
                Icon { glyph: Glyph::Clock }
            }
            button {
                r#type: "button",
                class: "btn-text",
                onclick: move |event| {
                    event.stop_propagation();
                    app.settle(id.clone());
                },
                Icon { glyph: Glyph::Check }
                "Settle"
            }
        }
    }
}
