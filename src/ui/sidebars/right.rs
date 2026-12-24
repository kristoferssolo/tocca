//! The right sidebar (rail): recent activity and wake-ups, or the active
//! item's details, blockers, linked work, and replies.

use crate::{
    domain::{Context, Thread, ThreadId},
    ui::{
        AppState,
        icons::{Glyph, Icon},
        navigator::{self, Blocker, Details, Entry, Fact, Opens, RailView, Side, Tone},
        sidebars::Panel,
        time,
        view::{self, ContextIcon},
    },
};
use dioxus::prelude::*;
use jiff::{Timestamp, tz::TimeZone};
use std::sync::Arc;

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
            h2 { class: "font-[590] text-text", "Recent activity" }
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
    let snoozed = use_memo(move || state.groups.read().snoozed.clone());
    let now = Timestamp::now();
    let wake_ups = navigator::wake_ups(&snoozed.read(), now, &TimeZone::system());
    rsx! {
        if entries.read().is_empty() {
            p { class: "py-2 text-xs text-muted", "No recent replies." }
        }
        ul {
            for entry in entries.read().iter() {
                li { key: "{entry.thread}-{entry.tab}",
                    EntryButton {
                        age: entry.at.map(|at| time::age(at, now)),
                        entry: entry.clone(),
                        current: false,
                    }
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
fn EntryButton(entry: Entry, current: bool, age: Option<String>) -> Element {
    let state = use_context::<AppState>();
    let Entry {
        thread,
        tab,
        icon,
        title,
        detail,
        unread,
        ..
    } = entry;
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
fn ItemDetails(thread: ReadSignal<Arc<Thread>>) -> Element {
    let state = use_context::<AppState>();
    let existing_blockers = use_memo(move || {
        let thread = thread.read();
        let mut ids = Vec::new();
        for context in &thread.contexts {
            if let Context::Ticket(ticket) = &context.context {
                for link in ticket.unresolved_blockers() {
                    let own = ThreadId::for_ticket(&link.other.key);
                    if own != thread.id && !ids.contains(&own) {
                        ids.push(own);
                    }
                }
            }
        }
        if ids.is_empty() {
            return Vec::new();
        }
        let threads = state.threads.read();
        ids.retain(|id| threads.iter().any(|other| other.id == *id));
        ids
    });
    let thread = thread.read();
    let chosen_for = thread.id.clone();
    let chosen = use_memo(move || state.tabs.read().get(&chosen_for).cloned())();
    let order_for = thread.id.clone();
    let saved = use_memo(move || state.tab_orders.read().get(&order_for).cloned())();
    let listed_for = thread.id.clone();
    let listed = use_memo(move || state.reviewing() && state.listed.read().contains(&listed_for))();
    let tabs = view::order_tabs(view::tabs(&thread), saved.as_deref());
    let current = tabs
        .get(view::active_tab(&thread, &tabs, chosen.as_deref(), listed))
        .map(|tab| tab.key.clone());
    let now = Timestamp::now();
    let existing = existing_blockers.read();
    let Details {
        facts,
        blockers,
        linked,
        replies,
    } = navigator::details(
        &thread,
        &tabs,
        current.as_deref(),
        |id| existing.contains(id),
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
                            age: link.entry.at.map(|at| time::age(at, now)),
                            entry: link.entry,
                            current: link.current,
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
                        EntryButton {
                            age: reply.at.map(|at| time::age(at, now)),
                            entry: reply,
                            current: false,
                        }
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
