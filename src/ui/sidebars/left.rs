//! The left sidebar (navigator): search, the pins, the user's moves, then at
//! the bottom the shelves and the other lists, which fold, and at the foot
//! Settings, the standup, a new note, and the sync status.

use crate::{
    domain::Thread,
    ui::{
        AppState, Standup,
        icons::{Glyph, Icon},
        navigator::{self, Side},
        send_eval,
        shortcuts::keymap::Command,
        sidebars::{
            Fold, Panel, use_panel_shown,
            work::{Moves, Shelves},
        },
        view::{self, Section},
    },
};
use dioxus::prelude::*;
use jiff::Timestamp;
use std::sync::Arc;

/// The navigator's search field
pub const SEARCH_FIELD_ID: &str = "navigator-search";

/// The section that folds the other lists
pub const LISTS_ID: &str = "navigator-lists";

/// Takes the keyboard focus off the field with the id it receives
const BLUR_SCRIPT: &str =
    "const id = await dioxus.recv(); document.getElementById(id)?.blur(); return true;";

/// The sections the main pane can list instead of the user's moves
const LISTS: [(Section, Glyph); 5] = [
    (Section::Inbox, Glyph::Inbox),
    (Section::Todo, Glyph::List),
    (Section::Unread, Glyph::Mail),
    (Section::Reviews, Glyph::Review),
    (Section::MyPrs, Glyph::PullRequest),
];

#[component]
pub fn Navigator() -> Element {
    rsx! {
        Panel {
            side: Side::Left,
            label: "Workspace",
            heading: rsx! {
                SearchField {}
            },
            nav {
                class: "side-scroll",
                aria_label: "Work",
                "data-side": "",
                "data-motion-scroll": "",
                Pins {}
                Moves {}
                div { class: "side-folds",
                    Shelves {}
                    Lists {}
                }
            }
            Foot {}
        }
    }
}

/// The pinned items, once there are any
#[component]
fn Pins() -> Element {
    let state = use_context::<AppState>();
    let pinned = use_memo(move || {
        let pins = state.pins.read();
        let pins = pins.as_deref().unwrap_or_default();
        if pins.is_empty() {
            return Vec::new();
        }
        navigator::pinned(pins, &state.threads.read())
    });
    let pinned = pinned.read();
    if pinned.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { aria_label: "Pinned",
            h2 { class: "side-heading", "Pinned" }
            ul { class: "px-1.5",
                for thread in pinned.iter() {
                    PinItem { key: "{thread.id}", thread: Arc::clone(thread) }
                }
            }
        }
    }
}

/// The other ways to list the work, folded away until the user opens them
#[component]
fn Lists() -> Element {
    let state = use_context::<AppState>();
    let counts = use_memo(move || {
        let groups = state.groups.read();
        LISTS.map(|(section, _)| {
            let unread = match section {
                Section::Unread => 0,
                _ => groups.section_unread(section),
            };
            (groups.section(section).len(), unread)
        })
    })();
    let open = use_memo(move || state.panels.read().unwrap_or_default().lists)();
    let searching = use_memo(move || state.active_query.read().is_some())();
    let section = (state.section)();
    rsx! {
        section { id: LISTS_ID, aria_label: "Lists",
            h2 {
                button {
                    r#type: "button",
                    class: "side-heading side-fold",
                    aria_expanded: open,
                    onclick: move |_| state.toggle_lists(),
                    "Lists"
                    span { class: "chevron ml-auto inline-flex",
                        Icon { glyph: Glyph::ChevronRight }
                    }
                }
            }
            Fold { open,
                div { class: "px-1.5",
                    for ((which, glyph), (count, new_count)) in LISTS.into_iter().zip(counts) {
                        NavItem {
                            key: "{which.title()}",
                            section: which,
                            glyph,
                            count,
                            new_count,
                            current: section == which && !searching,
                        }
                    }
                }
            }
        }
    }
}

/// Settings, the standup and a new note, and when the sources last synced.
/// A click on that refreshes them; its tooltip lists sync errors.
#[component]
fn Foot() -> Element {
    let state = use_context::<AppState>();
    let sources = use_memo(move || state.inbox.read().sources.clone());
    let sources = sources.read();
    let sync = view::sync_label(&sources, (state.syncing)(), Timestamp::now());
    let errors = view::sync_errors(&sources);
    let failed = !errors.is_empty();
    let tip = if failed {
        errors
    } else {
        "Refresh now".to_owned()
    };
    rsx! {
        div { class: "side-foot",
            SettingsButton { in_header: false }
            StandupButton { in_header: false }
            button {
                r#type: "button",
                class: "btn-icon",
                "data-tip": state.shortcuts.tip("New note", Command::NewNote),
                aria_label: "New note",
                aria_keyshortcuts: state.shortcuts.aria(Command::NewNote),
                aria_pressed: (state.composing)(),
                onclick: move |_| {
                    state.close_drawer();
                    let mut composing = state.composing;
                    composing.toggle();
                },
                Icon { glyph: Glyph::Plus }
            }
            if let Some(sync) = sync {
                button {
                    r#type: "button",
                    class: "btn-text ml-auto min-w-0 text-xs",
                    class: if failed { "text-text" },
                    "data-tip": "{tip}",
                    disabled: (state.syncing)(),
                    onclick: move |_| state.refresh(),
                    Icon { glyph: Glyph::Refresh }
                    span { class: "truncate", "{sync}" }
                }
            }
        }
    }
}

/// Filters every section as the user types. Escape clears it and leaves it.
/// Over the outline in a narrow window, Enter closes the sidebar to show the
/// results.
#[component]
fn SearchField() -> Element {
    let state = use_context::<AppState>();
    let query = state.query.read().clone().unwrap_or_default();
    rsx! {
        label { class: "side-search",
            Icon { glyph: Glyph::Search }
            input {
                id: SEARCH_FIELD_ID,
                r#type: "text",
                aria_label: "Search work",
                aria_keyshortcuts: state.shortcuts.aria(Command::Search),
                placeholder: "Search",
                spellcheck: "false",
                autocomplete: "off",
                value: "{query}",
                oninput: move |event| {
                    let text = event.value();
                    state.set_query((!text.is_empty()).then_some(text));
                },
                onkeydown: move |event| match event.key() {
                    Key::Enter if !event.is_composing() => state.close_drawer(),
                    Key::Escape => {
                        let in_drawer = state.drawer.peek().is_some();
                        if state.query.peek().is_some() {
                            // The drawer stays open until a second Escape
                            event.stop_propagation();
                            state.set_query(None);
                        }
                        if !in_drawer {
                            send_eval(BLUR_SCRIPT, SEARCH_FIELD_ID);
                        }
                    }
                    _ => {}
                },
            }
        }
    }
}

/// Opens Settings, from the foot of the navigator or the outline's header.
/// The one `in_header` shows only while the navigator does not.
#[component]
pub fn SettingsButton(in_header: bool) -> Element {
    let state = use_context::<AppState>();
    let navigator_shown = use_panel_shown(Side::Left);
    rsx! {
        button {
            r#type: "button",
            class: "btn-icon",
            class: if in_header && navigator_shown { "nav-narrow" },
            "data-tip": state.shortcuts.tip("Settings", Command::Settings),
            "data-tip-side": if in_header { "bottom" },
            aria_label: "Settings",
            aria_keyshortcuts: state.shortcuts.aria(Command::Settings),
            onclick: move |_| {
                state.close_drawer();
                state.settings.show(None);
            },
            Icon { glyph: Glyph::Settings }
        }
    }
}

/// Drafts the standup; placed as [`SettingsButton`] is
#[component]
pub fn StandupButton(in_header: bool) -> Element {
    let state = use_context::<AppState>();
    let navigator_shown = use_panel_shown(Side::Left);
    let drafting = use_memo(move || *state.standup.shown.read() == Standup::Drafting)();
    let label = if drafting {
        "Drafting standup…"
    } else {
        "Draft standup"
    };
    rsx! {
        button {
            r#type: "button",
            class: "btn-icon",
            class: if in_header && navigator_shown { "nav-narrow" },
            "data-tip": state.shortcuts.tip(label, Command::DraftStandup),
            "data-tip-side": if in_header { "bottom" },
            aria_label: label,
            aria_keyshortcuts: state.shortcuts.aria(Command::DraftStandup),
            disabled: drafting,
            onclick: move |_| {
                state.close_drawer();
                state.draft_standup();
            },
            Icon { glyph: Glyph::Standup }
        }
    }
}

/// One section in the navigator with its count; `new_count` of its items
/// are unread, which a dot marks.
#[component]
fn NavItem(
    section: Section,
    glyph: Glyph,
    count: usize,
    new_count: usize,
    current: bool,
) -> Element {
    let state = use_context::<AppState>();
    let unread_list = section == Section::Unread;
    rsx! {
        button {
            r#type: "button",
            class: "nav-item",
            aria_current: if current { "page" },
            onclick: move |_| {
                state.show(section);
                state.close_drawer();
            },
            Icon { glyph }
            span { class: "min-w-0 flex-1 truncate", "{section.title()}" }
            if new_count > 0 {
                span { class: "new-dot nav-new", "aria-hidden": "true" }
                span { class: "sr-only", "{new_count} unread, " }
            }
            span {
                class: "nav-count",
                class: if unread_list && count > 0 { "text-blue" },
                "{count}"
            }
        }
    }
}

/// A pinned item: its key and title, opening it on a click, and Unpin on
/// hover or focus.
#[component]
fn PinItem(thread: Arc<Thread>) -> Element {
    let state = use_context::<AppState>();
    let active_id = thread.id.clone();
    let active = use_memo(move || state.active().as_ref() == Some(&active_id))();
    let open_id = thread.id.clone();
    let unpin_id = thread.id.clone();
    let key = view::key(&thread);
    let unread = view::is_unread(&thread);
    rsx! {
        li { class: "nav-pin-item",
            button {
                r#type: "button",
                class: "nav-pin",
                aria_current: if active { "true" },
                onclick: move |_| state.go_to(&open_id, None),
                span { class: if active { "text-blue" } else { "text-muted" },
                    Icon { glyph: Glyph::Pin }
                }
                span { class: "min-w-0 flex-1",
                    if let Some(key) = key {
                        span { class: "nav-pin-key", "{key}" }
                    }
                    span { class: "nav-pin-title",
                        if unread {
                            span { class: "new-dot", "aria-hidden": "true" }
                            span { class: "sr-only", "Unread: " }
                        }
                        "{thread.title}"
                    }
                }
            }
            button {
                r#type: "button",
                class: "btn-icon nav-unpin",
                "data-tip": "Unpin",
                aria_label: "Unpin {thread.title}",
                onclick: move |_| state.toggle_pin(&unpin_id),
                Icon { glyph: Glyph::X }
            }
        }
    }
}
