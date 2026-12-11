//! The thread list: the user's moves on top, the other states collapsed below.

use crate::{
    api::SourceStatus,
    domain::{Thread, ThreadId, ThreadState},
    ui::{
        AppState, Standup,
        icons::{Glyph, Icon},
        time, use_replay,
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
    let inbox_count = groups.inbox.len();
    let pop = use_replay(inbox_count).class("pop-a", "pop-b");
    let drafting = *state.standup.read() == Standup::Drafting;
    let standup_label = if drafting {
        "Drafting standup…"
    } else {
        "Draft standup"
    };
    rsx! {
        nav {
            aria_label: "Threads",
            class: "relative flex w-[280px] shrink-0 flex-col border-r border-border bg-sidebar p-2",
            div { class: "flex items-center gap-2 px-2.5 pt-1.5 pb-2.5",
                span { class: "font-semibold text-text", "Inbox" }
                span { class: "text-muted {pop}", "{inbox_count}" }
                button {
                    r#type: "button",
                    class: "btn-icon ml-auto",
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
                    onclick: move |_| state.select(None),
                    Icon { glyph: Glyph::Plus }
                }
            }
            div {
                class: "min-h-0 flex-1 overflow-y-auto",
                "data-motion-scroll": "",
                ul { class: "relative", "data-motion-list": "inbox",
                    for thread in &groups.inbox {
                        ThreadRow { key: "{thread.id}", thread: Arc::clone(thread) }
                    }
                }
                if groups.inbox.is_empty() {
                    p { class: "mx-2.5 my-6 text-muted", "Nothing needs you." }
                }
            }
            div {
                class: "max-h-[45%] shrink-0 overflow-y-auto pt-1.5",
                "data-motion-scroll": "",
                Group {
                    name: "Todo",
                    threads: groups.todo.clone(),
                    flags_new: true,
                }
                Group {
                    name: "Waiting",
                    threads: groups.waiting.clone(),
                    flags_new: false,
                }
                Group {
                    name: "Snoozed",
                    threads: groups.snoozed.clone(),
                    flags_new: false,
                }
                Group {
                    name: "Settled",
                    threads: groups.settled.clone(),
                    flags_new: false,
                }
            }
            Status {}
            UndoToast {}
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
        div { class: "px-2.5 pt-2 text-xs text-muted",
            if info.fixtures {
                p { "Fixture data. Changes are disabled." }
            }
            for line in info.setup.iter() {
                p { key: "{line}", "{line}" }
            }
            if let Some(notice) = state.notice.read().as_ref() {
                p { class: "text-text", "{notice}" }
            }
        }
        div { class: "flex items-center gap-2 px-1.5 pt-1.5 pb-0.5 text-xs",
            if let Some(sync) = sync {
                button {
                    r#type: "button",
                    class: "btn-text min-w-0",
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

/// A two-line inbox row: the title and age, then the context icons and a
/// muted subtitle. Hovering or focusing it fades the age out and Snooze and
/// Settle in.
#[component]
fn ThreadRow(thread: Arc<Thread>) -> Element {
    let state = use_context::<AppState>();
    let selected_id = thread.id.clone();
    // Each row is keyed by thread.id, so isolating selection in a memo means
    // switching threads re-renders only the old and new selected rows.
    let selected = use_memo(move || state.selected.read().as_ref() == Some(&selected_id));
    let selected = selected();
    let subtitle = view::row_subtitle(&thread);
    let icons = view::row_icons(&thread);
    let age = time::age(thread.updated_at, Timestamp::now());
    let id = thread.id.clone();
    let snooze_id = thread.id.clone();
    let settle_id = thread.id.clone();
    rsx! {
        li { class: "row", "data-selected": selected.then_some(""),
            button {
                r#type: "button",
                class: "flex w-full cursor-pointer flex-col gap-0.5 rounded-lg px-2.5 py-2 text-left",
                aria_current: selected,
                onclick: move |_| state.select(Some(id.clone())),
                span { class: "flex items-center gap-2",
                    span { class: "min-w-0 flex-1 truncate text-title", "{thread.title}" }
                    span { class: "row-age shrink-0 text-xs text-muted", "{age}" }
                }
                span { class: "flex items-center gap-1.5 text-xs text-muted",
                    for icon in icons {
                        span {
                            class: "{icon.icon.app_class()}",
                            class: if !icon.mine { "opacity-40" },
                            "data-tip": "{icon.label}",
                            Icon { glyph: icon.icon.into() }
                        }
                    }
                    span { class: "min-w-0 truncate", "{subtitle}" }
                }
            }
            span { class: "row-actions absolute top-1 right-1.5 flex gap-0.5",
                button {
                    r#type: "button",
                    class: "btn-icon",
                    "data-tip": "Snooze until tomorrow",
                    aria_label: "Snooze until tomorrow",
                    onclick: move |_| state.snooze(snooze_id.clone()),
                    Icon { glyph: Glyph::Clock }
                }
                button {
                    r#type: "button",
                    class: "btn-icon btn-label",
                    onclick: move |_| state.settle(settle_id.clone()),
                    Icon { glyph: Glyph::Check }
                    "Settle"
                }
            }
        }
    }
}

/// A section with its count. Its rows stay rendered while it is closed so it
/// can open and close with a height transition and rows can animate into it.
/// With `flags_new`, threads that changed since the user last opened them get
/// a blue dot, and the name gets a count of those that also changed since
/// the section was last opened.
#[component]
fn Group(name: &'static str, threads: Vec<Arc<Thread>>, flags_new: bool) -> Element {
    let state = use_context::<AppState>();
    let mut open = use_signal(|| false);
    let is_open = open();
    let count = threads.len();
    let (fresh, fresh_count) = {
        let seen = state.todo_seen.read();
        let seen = seen.as_ref().filter(|_| flags_new);
        let fresh: Vec<bool> = threads
            .iter()
            .map(|thread| seen.is_some_and(|seen| seen.is_unopened(thread)))
            .collect();
        let count = threads
            .iter()
            .filter(|thread| seen.is_some_and(|seen| seen.is_new(thread)))
            .count();
        (fresh, count)
    };
    let pop = use_replay(count).class("pop-a", "pop-b");
    let body_id = format!("section-{}", name.to_lowercase());
    let threads_ids: Vec<ThreadId> = threads.iter().map(|thread| thread.id.clone()).collect();
    let now = Timestamp::now();
    let zone = TimeZone::system();
    rsx! {
        button {
            r#type: "button",
            class: "flex w-full cursor-pointer items-center gap-2 rounded-lg px-2.5 py-1.5 text-sidebar-muted hover:text-text",
            aria_expanded: is_open,
            aria_controls: "{body_id}",
            onclick: move |_| {
                open.toggle();
                if flags_new && open() {
                    state.open_todo(&threads_ids);
                }
            },
            span { class: "chevron inline-flex",
                Icon { glyph: Glyph::ChevronRight }
            }
            "{name}"
            span { class: "text-muted {pop}", "{count}" }
            if fresh_count > 0 {
                span { class: "text-xs text-link", "· {fresh_count} new" }
            }
        }
        div {
            id: "{body_id}",
            class: "section-body",
            "data-open": is_open.then_some(""),
            // The interpreter writes `inert="false"` for a false bool, which still disables.
            inert: (!is_open).then_some("true"),
            div {
                ul { class: "relative", "data-motion-list": name,
                    for (thread, fresh) in threads.into_iter().zip(fresh) {
                        GroupRow {
                            key: "{thread.id}",
                            label: view::group_label(&thread, now, &zone),
                            thread,
                            fresh,
                        }
                    }
                }
            }
        }
    }
}

/// A one-line row in a section. A `fresh` row has a blue dot until opened.
#[component]
fn GroupRow(thread: Arc<Thread>, label: String, fresh: bool) -> Element {
    let state = use_context::<AppState>();
    let selected_id = thread.id.clone();
    let selected = use_memo(move || state.selected.read().as_ref() == Some(&selected_id));
    let selected = selected();
    let id = thread.id.clone();
    let reopen_id = thread.id.clone();
    let marked = matches!(
        thread.state,
        ThreadState::Snoozed { .. } | ThreadState::Settled { .. }
    );
    rsx! {
        li {
            class: "row flex items-center gap-1 pr-1.5 text-sidebar-muted",
            "data-selected": selected.then_some(""),
            button {
                r#type: "button",
                class: "flex min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-lg py-[5px] pr-1 pl-[30px] text-left hover:text-text",
                class: if selected { "text-text" },
                aria_current: selected,
                onclick: {
                    let thread = Arc::clone(&thread);
                    move |_| {
                        if fresh {
                            state.open_todo_thread(&thread);
                        }
                        state.select(Some(id.clone()));
                    }
                },
                if fresh {
                    span {
                        class: "absolute left-[17px] size-1.5 rounded-full bg-link",
                        "aria-hidden": "true",
                    }
                    span { class: "sr-only", "New: " }
                }
                span { class: "min-w-0 flex-1 truncate", "{thread.title}" }
                span { class: "shrink-0 text-xs text-muted", "{label}" }
            }
            if marked {
                button {
                    r#type: "button",
                    class: "btn-icon row-actions h-[22px] w-[22px]",
                    "data-tip": "Back to inbox",
                    "data-tip-side": "right",
                    aria_label: "Back to inbox",
                    onclick: move |_| state.reopen(reopen_id.clone()),
                    Icon { glyph: Glyph::Undo }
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
            class: "toast absolute right-4 bottom-4 left-4 flex items-center gap-2 rounded-[10px] border border-control-hover bg-control px-2.5 py-2 shadow-[0_14px_32px_-18px_rgba(0,0,0,0.75)]",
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
