//! The left sidebar (navigator): search, outline sections, pins, GitHub pull
//! requests, and the Settings and standup triggers.

use crate::{
    domain::Thread,
    ui::{
        AppState, Standup,
        icons::{Glyph, Icon},
        navigator::{self, Side},
        send_eval,
        shortcuts::keymap::Command,
        sidebars::{Panel, use_panel_shown},
        view::{self, Section},
    },
};
use dioxus::prelude::*;
use std::sync::Arc;

/// The navigator's search field
pub const SEARCH_FIELD_ID: &str = "navigator-search";

/// Takes the keyboard focus off the field with the id it receives
const BLUR_SCRIPT: &str =
    "const id = await dioxus.recv(); document.getElementById(id)?.blur(); return true;";

#[derive(Clone, Copy, PartialEq, Eq)]
struct NavCounts {
    inbox: (usize, usize),
    todo: (usize, usize),
    unread: usize,
    reviews: (usize, usize),
    my_prs: (usize, usize),
}

impl NavCounts {
    const fn of(self, section: Section) -> (usize, usize) {
        match section {
            Section::Attention => (0, 0),
            Section::Inbox => self.inbox,
            Section::Todo => self.todo,
            Section::Unread => (self.unread, 0),
            Section::Reviews => self.reviews,
            Section::MyPrs => self.my_prs,
        }
    }
}

/// The left sidebar: search, the outline's sections with their counts, the
/// pinned items, the user's pull requests, then Settings and the standup draft.
#[component]
pub fn Navigator() -> Element {
    let state = use_context::<AppState>();
    let counts = use_memo(move || {
        let groups = state.groups.read();
        NavCounts {
            inbox: (groups.inbox.len(), groups.section_unread(Section::Inbox)),
            todo: (groups.todo.len(), groups.section_unread(Section::Todo)),
            unread: groups.unread.len(),
            reviews: (
                groups.reviews.len(),
                groups.section_unread(Section::Reviews),
            ),
            my_prs: (groups.my_prs.len(), groups.section_unread(Section::MyPrs)),
        }
    })();
    let searching = use_memo(move || state.active_query.read().is_some())();
    let section = (state.section)();
    let reviewing = state.reviewing();
    let pinned = use_memo(move || {
        let pins = state.pins.read();
        let pins = pins.as_deref().unwrap_or_default();
        if pins.is_empty() {
            return Vec::new();
        }
        navigator::pinned(pins, &state.threads.read())
    });
    let pinned = pinned.read();
    let item = |which: Section, glyph: Glyph| {
        let (count, new_count) = counts.of(which);
        rsx! {
            NavItem {
                section: which,
                glyph,
                count,
                new_count,
                current: section == which && !searching,
                show_zero: !reviewing,
            }
        }
    };
    let (attention_count, attention_unread) = use_memo(move || {
        let requests = state.attention.requests.read();
        let mut count = 0_usize;
        let mut unread = 0_usize;
        for request in requests.iter() {
            if request.kind.group().is_immediate() {
                count = count.saturating_add(1);
                if request.unread {
                    unread = unread.saturating_add(1);
                }
            }
        }
        (count, unread)
    })();
    rsx! {
        Panel {
            side: Side::Left,
            label: "Workspace",
            heading: rsx! {
                SearchField {}
            },
            nav { class: "flex min-h-0 flex-1 flex-col", aria_label: "Work",
                NavItem {
                    section: Section::Attention,
                    glyph: Glyph::Bell,
                    count: attention_count,
                    new_count: attention_unread,
                    current: section == Section::Attention && !searching,
                    show_zero: !reviewing,
                }
                {item(Section::Inbox, Glyph::Inbox)}
                {item(Section::Todo, Glyph::List)}
                {item(Section::Unread, Glyph::Mail)}
                if !reviewing || !pinned.is_empty() {
                    h3 { class: "side-subtitle", "Pinned" }
                    if pinned.is_empty() {
                        p { class: "px-1.5 py-1 text-xs text-muted",
                            "Pin a work item to keep it here."
                        }
                    }
                    ul {
                        for thread in pinned.iter() {
                            PinItem {
                                key: "{thread.id}",
                                thread: Arc::clone(thread),
                            }
                        }
                    }
                }
                if !reviewing {
                    h3 { class: "side-subtitle", "GitHub" }
                }
                div { class: if reviewing { "mt-4" },
                    {item(Section::Reviews, Glyph::Review)}
                    {item(Section::MyPrs, Glyph::PullRequest)}
                }
                div { class: "mt-auto flex gap-1 pt-5",
                    SettingsButton { in_header: false }
                    StandupButton { in_header: false }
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
            class: if in_header && navigator_shown { "panel-narrow" },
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
            class: if in_header && navigator_shown { "panel-narrow" },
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
    show_zero: bool,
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
            if count > 0 || show_zero {
                span {
                    class: "nav-count",
                    class: if unread_list && count > 0 { "text-blue" },
                    "{count}"
                }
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
