//! The main pane: the step the user is on, or a section or search results as
//! an outline. Items there expand in place, several at a time, with a side tab
//! per context that the user can reorder.

mod actions;
mod header;
mod item;
mod read;
mod tabs;

pub use crate::ui::outline::{
    actions::{PinButton, StartButton, StartFailure, is_marked},
    header::SEARCH_ID,
    item::{ItemDetail, row_id},
    read::{ReadMenu, use_read_after_dwell},
    tabs::tab_id,
};
use crate::ui::{
    AppState, Standup,
    attention::pane::WorkPane,
    detail::{Composer, review_source},
    outline::{
        header::{Header, Notices, PaneHeader, SearchBar},
        item::WorkItem,
    },
    standup::StandupPanel,
    use_replay,
    view::{self, Section},
};
use dioxus::prelude::*;
use std::{iter, sync::Arc};

#[component]
pub fn Outline() -> Element {
    let state = use_context::<AppState>();
    let (todo_count, todo_unread, any_unread) = use_memo(move || {
        let groups = state.groups.read();
        (
            groups.todo.len(),
            groups.section_unread(Section::Todo),
            !groups.unread.is_empty(),
        )
    })();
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
    let count = if unread_only || (query.is_none() && section == Section::Unread) {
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
            class: if reviews { "reviews-view" } else { "max-w-[1100px]" },
            if attends {
                PaneHeader {}
            } else {
                Header {
                    source,
                    title,
                    count,
                    pop,
                    searching: query.is_some(),
                    todo_count,
                    todo_unread,
                    any_unread,
                }
            }
            SearchBar {}
            Notices {}
            StandupSlot {}
            ComposerSlot {}
            if attends {
                WorkPane {}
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

/// Offers Undo for a few seconds after work is put away, and says what brings
/// it back.
#[component]
pub fn UndoToast() -> Element {
    let state = use_context::<AppState>();
    let toast = state.toast.read();
    rsx! {
        div {
            class: "toast fixed right-4 bottom-4 z-40 flex w-[min(360px,calc(100%-32px))] items-center gap-2 rounded-[10px] border border-control-hover bg-control px-2.5 py-2 shadow-[0_14px_32px_-18px_rgba(0,0,0,0.75)]",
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
