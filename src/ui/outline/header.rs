//! Outline header bar, inline search bar, and setup/error notices.

use crate::ui::{
    AppState,
    icons::{Glyph, Icon},
    navigator::Side,
    shortcuts::keymap::Command,
    sidebars::{SettingsButton, ShowPanel, StandupButton, use_panel_shown},
    view::Section,
};
use dioxus::prelude::*;

pub const SEARCH_ID: &str = "search";

/// The buttons that show the sidebars, over the step the user is on.
#[component]
pub(super) fn PaneHeader() -> Element {
    rsx! {
        header { class: "flex min-h-8 items-center justify-between",
            ShowPanel { side: Side::Left }
            span { class: "ml-auto inline-flex",
                ShowPanel { side: Side::Right }
            }
        }
    }
}

/// The section's title and count, the way back to Your move, and the tools.
#[component]
pub(super) fn Header(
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
    let unread_only = (state.unread_only)();
    let reviews = state.reviewing();
    let mut tools_open = use_signal(|| false);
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
                    HeaderActions {
                        searching,
                        reviews,
                        todo_count,
                        todo_unread,
                        any_unread,
                    }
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
                    HeaderActions {
                        searching,
                        reviews,
                        todo_count,
                        todo_unread,
                        any_unread,
                    }
                }
            }
        }
    }
}

/// Action buttons in the outline header, mounted only when visible so PR
/// reviews do not build or clone hidden controls.
#[component]
fn HeaderActions(
    searching: bool,
    reviews: bool,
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
    rsx! {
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
                onclick: move |_| state.show(Section::Attention),
                "{Section::Attention.title()}"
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
            class: if navigator_shown { "nav-narrow" },
            "data-tip": shortcuts.tip("Search", Command::Search),
            "data-tip-side": "bottom",
            aria_label: "Search work",
            aria_keyshortcuts: shortcuts.aria(Command::Search),
            aria_pressed: search_open,
            onclick: move |_| state.toggle_search(),
            Icon { glyph: Glyph::Search }
        }
        SettingsButton { in_header: true }
    }
}

/// Filters every section by title, key, person, or text while the navigator
/// and its search field are out of view. Escape closes it.
#[component]
pub(super) fn SearchBar() -> Element {
    let state = use_context::<AppState>();
    let navigator_shown = use_panel_shown(Side::Left);
    let Some(query) = state.query.read().clone() else {
        return rsx! {};
    };
    rsx! {
        div { class: "outline-search", class: if navigator_shown { "nav-narrow" },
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
pub(super) fn Notices() -> Element {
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
