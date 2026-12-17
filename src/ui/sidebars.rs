//! The sidebars beside the outline. The left one, the navigator, switches
//! between Needs attention, My work, Todo, Unread, the user's pins, and their pull requests.
//! The right one shows recent activity, or the details of the item the user
//! works in. Wide windows show them in the margins around the outline, each
//! hidden on demand; narrow windows open them over the outline instead.

use crate::{
    domain::Thread,
    ui::{
        AppState, Standup,
        attention::requests,
        focus_after_render,
        icons::{Glyph, Icon},
        navigator::{self, Blocker, Details, Entry, Fact, Opens, RailView, Side, Tone},
        send_eval,
        shortcuts::keymap::Command,
        time,
        view::{self, ContextIcon, Section},
    },
};
use dioxus::prelude::*;
use jiff::{Timestamp, tz::TimeZone};
use std::sync::Arc;

/// The navigator's search field
pub const SEARCH_FIELD_ID: &str = "navigator-search";

/// Takes the keyboard focus off the field with the id it receives
const BLUR_SCRIPT: &str =
    "const id = await dioxus.recv(); document.getElementById(id)?.blur(); return true;";

impl Side {
    const fn panel_id(self) -> &'static str {
        match self {
            Self::Left => "navigator",
            Self::Right => "rail",
        }
    }

    /// The narrow window's button that opens this side's drawer
    pub const fn opener_id(self) -> &'static str {
        match self {
            Self::Left => "navigator-open",
            Self::Right => "rail-open",
        }
    }

    pub const fn closer_id(self) -> &'static str {
        match self {
            Self::Left => "navigator-close",
            Self::Right => "rail-close",
        }
    }

    const fn glyph(self) -> Glyph {
        match self {
            Self::Left => Glyph::PanelLeft,
            Self::Right => Glyph::PanelRight,
        }
    }

    const fn command(self) -> Command {
        match self {
            Self::Left => Command::LeftSidebar,
            Self::Right => Command::RightSidebar,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Left => "navigation",
            Self::Right => "right sidebar",
        }
    }
}

/// Whether sidebar `side` shows beside the outline, as the user left it
pub fn use_panel_shown(side: Side) -> bool {
    let state = use_context::<AppState>();
    use_memo(move || state.panel_shown(side))()
}

/// The outline header's button that shows sidebar `side`: in a wide window
/// while the user hides it, and in a narrow one always, where it opens the
/// sidebar over the outline. CSS picks the one the window width needs.
#[component]
pub fn ShowPanel(side: Side) -> Element {
    let state = use_context::<AppState>();
    let shown = use_panel_shown(side);
    let drawer = use_memo(move || *state.drawer.read() == Some(side))();
    let label = format!("Show {}", side.name());
    let tip = state.shortcuts.tip(&label, side.command());
    let keys = state.shortcuts.aria(side.command());
    rsx! {
        if !shown {
            button {
                r#type: "button",
                class: "btn-icon panel-wide",
                "data-tip": "{tip}",
                "data-tip-side": "bottom",
                aria_label: "{label}",
                aria_keyshortcuts: keys.clone(),
                aria_controls: side.panel_id(),
                aria_expanded: "false",
                onclick: move |_| state.toggle_panel(side),
                Icon { glyph: side.glyph() }
            }
        }
        button {
            r#type: "button",
            id: side.opener_id(),
            class: "btn-icon panel-narrow",
            "data-tip": "{tip}",
            "data-tip-side": "bottom",
            aria_label: "{label}",
            aria_keyshortcuts: keys,
            aria_controls: side.panel_id(),
            aria_expanded: drawer,
            onclick: move |_| {
                state.toggle_drawer(side);
                focus_after_render(side.closer_id());
            },
            Icon { glyph: side.glyph() }
        }
    }
}

/// A sidebar's frame: its header, with the button that hides it, then its
/// content. Escape closes it while it is open over the outline.
#[component]
fn Panel(side: Side, label: String, heading: Element, children: Element) -> Element {
    let state = use_context::<AppState>();
    let shown = use_panel_shown(side);
    let drawer = use_memo(move || *state.drawer.read() == Some(side))();
    let hide = format!("Hide {}", side.name());
    let hide_tip = state.shortcuts.tip(&hide, side.command());
    let close_drawer = move || {
        state.close_drawer();
        focus_after_render(side.opener_id());
    };
    rsx! {
        aside {
            id: side.panel_id(),
            class: "side-panel",
            class: if side == Side::Left { "side-left" } else { "side-right" },
            aria_label: "{label}",
            "data-collapsed": (!shown).then_some(""),
            "data-drawer": drawer.then_some(""),
            onkeydown: move |event| {
                if drawer && event.key() == Key::Escape {
                    close_drawer();
                }
            },
            div { class: "side-head",
                {heading}
                button {
                    r#type: "button",
                    class: "btn-icon panel-wide ml-auto",
                    "data-tip": "{hide_tip}",
                    "data-tip-side": "bottom",
                    aria_label: "{hide}",
                    aria_keyshortcuts: state.shortcuts.aria(side.command()),
                    aria_controls: side.panel_id(),
                    aria_expanded: "true",
                    onclick: move |_| state.toggle_panel(side),
                    Icon { glyph: side.glyph() }
                }
                button {
                    r#type: "button",
                    id: side.closer_id(),
                    class: "btn-icon panel-narrow ml-auto",
                    "data-tip": "Close",
                    "data-tip-side": "bottom",
                    aria_label: "Close {side.name()}",
                    onclick: move |_| close_drawer(),
                    Icon { glyph: Glyph::X }
                }
            }
            {children}
        }
    }
}

/// Dims the outline under an open drawer; a click on it closes the drawer.
#[component]
pub fn DrawerBackdrop() -> Element {
    let state = use_context::<AppState>();
    let open = use_memo(move || state.drawer.read().is_some())();
    if !open {
        return rsx! {};
    }
    rsx! {
        div {
            class: "drawer-backdrop",
            "aria-hidden": "true",
            onclick: move |_| state.close_drawer(),
        }
    }
}

/// The left sidebar: search, the outline's sections with their counts, the
/// pinned items, the user's pull requests, then Settings and the standup draft.
#[component]
pub fn Navigator() -> Element {
    let state = use_context::<AppState>();
    let groups = state.groups.read();
    let searching = use_memo(move || state.active_query.read().is_some())();
    let section = (state.section)();
    let reviewing = state.reviewing();
    let pinned = use_memo(move || {
        let pins = state.pins.read();
        navigator::pinned(pins.as_deref().unwrap_or_default(), &state.threads.read())
    });
    let pinned = pinned.read();
    let item = |which: Section, glyph: Glyph, unread_count: bool| {
        let threads = groups.section(which);
        rsx! {
            NavItem {
                section: which,
                glyph,
                count: threads.len(),
                new_count: if unread_count { 0 } else { groups.section_unread(which) },
                current: section == which && !searching,
                show_zero: !reviewing,
            }
        }
    };
    let requests = state.attention.requests.read();
    let unread = requests
        .iter()
        .filter(|request| request.unread && request.kind.group().is_immediate())
        .count();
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
                    count: requests::immediate(&requests),
                    new_count: unread,
                    current: section == Section::Attention && !searching,
                    show_zero: !reviewing,
                }
                {item(Section::Inbox, Glyph::Inbox, false)}
                {item(Section::Todo, Glyph::List, false)}
                {item(Section::Unread, Glyph::Mail, true)}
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
                    {item(Section::Reviews, Glyph::Review, false)}
                    {item(Section::MyPrs, Glyph::PullRequest, false)}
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

/// The right sidebar: the active item's details, or recent activity and
/// upcoming wake-ups. Opening another item turns it to Details; the user
/// may turn it back to Activity while reading.
#[component]
pub fn Rail() -> Element {
    let state = use_context::<AppState>();
    let active = use_memo(move || {
        let id = state.active()?;
        state
            .threads
            .read()
            .iter()
            .find(|thread| thread.id == id)
            .cloned()
    });
    let active = active.read().clone();
    let view = state.focus.read().view(active.is_some());
    let heading = if active.is_some() {
        rsx! {
            div {
                class: "rail-pager",
                role: "group",
                aria_label: "Right sidebar",
                for (label, page) in [("Details", RailView::Details), ("Activity", RailView::Activity)] {
                    button {
                        r#type: "button",
                        aria_pressed: view == page,
                        onclick: move |_| state.show_rail(page),
                        "{label}"
                    }
                }
            }
        }
    } else {
        rsx! {
            h2 { class: "side-title", "Recent activity" }
        }
    };
    let label = match (view, &active) {
        (RailView::Details, Some(thread)) => format!("Details of {}", thread.title),
        _ => "Activity".to_owned(),
    };
    rsx! {
        Panel { side: Side::Right, label, heading,
            match (view, active) {
                (RailView::Details, Some(thread)) => rsx! {
                    // Keyed, so its memos follow the item it shows
                    ItemDetails { key: "{thread.id}", thread }
                },
                _ => rsx! {
                    Activity {}
                },
            }
        }
    }
}

/// Recent messages from others across the inbox, then the snoozed items
/// that wake next.
#[component]
fn Activity() -> Element {
    let state = use_context::<AppState>();
    let entries = use_memo(move || navigator::recent_activity(&state.threads.read()));
    let now = Timestamp::now();
    let wake_ups = navigator::wake_ups(&state.groups.read().snoozed, now, &TimeZone::system());
    rsx! {
        if entries.read().is_empty() {
            p { class: "py-2 text-xs text-muted", "No recent replies." }
        }
        ul {
            for entry in entries.read().iter() {
                li { key: "{entry.thread}-{entry.tab}",
                    EntryButton { entry: entry.clone(), current: false, now }
                }
            }
        }
        if !wake_ups.is_empty() {
            h3 { class: "side-subtitle", "Waking up" }
            ul {
                for wake in wake_ups {
                    li { key: "{wake.thread}",
                        button {
                            r#type: "button",
                            class: "rail-entry",
                            onclick: move |_| state.go_to(&wake.thread, None),
                            span { class: "text-muted",
                                Icon { glyph: Glyph::Clock }
                            }
                            span { class: "rail-entry-text",
                                b { "{wake.title}" }
                                small { "{wake.when}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A line that opens a tab of an item in the outline.
#[component]
fn EntryButton(entry: Entry, current: bool, now: Timestamp) -> Element {
    let state = use_context::<AppState>();
    let Entry {
        thread,
        tab,
        icon,
        title,
        detail,
        at,
        unread,
    } = entry;
    let age = at.map(|at| time::age(at, now));
    rsx! {
        button {
            r#type: "button",
            class: "rail-entry",
            aria_current: if current { "true" },
            onclick: move |_| state.go_to(&thread, Some(tab.clone())),
            span { class: "{icon.app_class()}",
                Icon { glyph: icon.into() }
            }
            span { class: "rail-entry-text",
                b {
                    if unread {
                        span { class: "new-dot", "aria-hidden": "true" }
                        span { class: "sr-only", "Unread: " }
                    }
                    "{title}"
                }
                if !detail.is_empty() {
                    small { "{detail}" }
                }
            }
            if let Some(age) = age {
                span { class: "rail-age", "{age}" }
            }
        }
    }
}

/// What the right sidebar knows about the active item: where it stands,
/// what blocks it, its linked work with review and checks, and the latest
/// replies, each opening its place in the outline. Sections without
/// anything to show are left out. Showing it marks nothing read.
#[component]
fn ItemDetails(thread: Arc<Thread>) -> Element {
    let state = use_context::<AppState>();
    let chosen_for = thread.id.clone();
    let chosen = use_memo(move || state.tabs.read().get(&chosen_for).cloned())();
    let order_for = thread.id.clone();
    let saved = use_memo(move || state.tab_orders.read().get(&order_for).cloned())();
    let tabs = view::order_tabs(view::tabs(&thread), saved.as_deref());
    let current = tabs
        .get(view::active_tab(
            &thread,
            &tabs,
            chosen.as_deref(),
            state.reviewing() && state.listed.read().contains(&thread.id),
        ))
        .map(|tab| tab.key.clone());
    let now = Timestamp::now();
    let Details {
        facts,
        blockers,
        linked,
        replies,
    } = navigator::details(
        &thread,
        &tabs,
        current.as_deref(),
        |id| state.threads.read().iter().any(|other| other.id == *id),
        now,
        &TimeZone::system(),
    );
    let key = view::key(&thread);
    let pinned = use_memo({
        let id = thread.id.clone();
        move || {
            state
                .pins
                .read()
                .as_ref()
                .is_some_and(|pins| pins.contains(&id))
        }
    })();
    let pin_id = thread.id.clone();
    let pin_label = if pinned { "Unpin" } else { "Pin" };
    rsx! {
        div { class: "px-1.5",
            div { class: "rail-title",
                if let Some(key) = key {
                    span { class: "nav-pin-key", "{key}" }
                }
                span { class: "font-[570] text-text", "{thread.title}" }
            }
            dl { class: "rail-facts",
                for fact in facts {
                    FactRow { fact }
                }
            }
            button {
                r#type: "button",
                class: "btn-text -ml-1 mt-1 text-xs",
                aria_pressed: pinned,
                onclick: move |_| state.toggle_pin(&pin_id),
                Icon { glyph: Glyph::Pin }
                "{pin_label}"
            }
        }
        if !blockers.is_empty() {
            h3 { class: "side-subtitle text-pr-closed", "Blockers" }
            ul {
                for (index, blocker) in blockers.into_iter().enumerate() {
                    li { key: "{index}",
                        BlockerRow { blocker }
                    }
                }
            }
        }
        if !linked.is_empty() {
            h3 { class: "side-subtitle", "Linked work" }
            ul {
                for link in linked {
                    li { key: "{link.entry.tab}",
                        EntryButton {
                            entry: link.entry,
                            current: link.current,
                            now,
                        }
                        if !link.facts.is_empty() {
                            dl { class: "rail-facts pr-1.5 pl-7",
                                for fact in link.facts {
                                    FactRow { fact }
                                }
                            }
                        }
                    }
                }
            }
        }
        if !replies.is_empty() {
            h3 { class: "side-subtitle", "Recent replies" }
            ul {
                for (index, reply) in replies.into_iter().enumerate() {
                    li { key: "{index}", class: "rail-reply",
                        EntryButton { entry: reply, current: false, now }
                    }
                }
            }
        }
    }
}

/// Something that holds the item up: opens the blocking ticket's item or
/// Jira page, or the tab where the item waits.
#[component]
fn BlockerRow(blocker: Blocker) -> Element {
    let state = use_context::<AppState>();
    let Blocker {
        icon,
        title,
        detail,
        opens,
    } = blocker;
    let text = rsx! {
        span { class: icon.map_or("text-muted", ContextIcon::app_class),
            Icon { glyph: icon.map_or(Glyph::Hourglass, Glyph::from) }
        }
        span { class: "rail-entry-text",
            b { "{title}" }
            if !detail.is_empty() {
                small { "{detail}" }
            }
        }
    };
    let (thread, tab) = match opens {
        Opens::Item(thread) => (thread, None),
        Opens::Tab(thread, tab) => (thread, Some(tab)),
        Opens::Page(url) => {
            return rsx! {
                a {
                    class: "rail-entry",
                    href: "{url}",
                    "data-tip": "Open in Jira",
                    {text}
                }
            };
        }
        Opens::Nothing => {
            return rsx! {
                div { class: "rail-entry rail-entry-static", {text} }
            };
        }
    };
    rsx! {
        button {
            r#type: "button",
            class: "rail-entry",
            onclick: move |_| state.go_to(&thread, tab.clone()),
            {text}
        }
    }
}

#[component]
fn FactRow(fact: Fact) -> Element {
    let tone = match fact.tone {
        Tone::Plain => "text-text",
        Tone::Ok => "text-ok",
        Tone::Problem => "text-pr-closed",
        Tone::Mine => "text-blue",
    };
    rsx! {
        div { class: "rail-fact",
            dt { "{fact.label}" }
            dd { class: "{tone}", "{fact.value}" }
        }
    }
}
