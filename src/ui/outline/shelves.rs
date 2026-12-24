//! Collapsible bottom shelves (Waiting, Snoozed, Settled) and sync status bar.

use crate::ui::{
    AppState,
    icons::{Glyph, Icon},
    navigator::{self, SETTLED_PAGE},
    outline::item::WorkItem,
    view::{self, Shelf},
};
use dioxus::prelude::*;
use jiff::Timestamp;
use std::sync::Arc;

/// Waiting, Snoozed, and Settled under the outline, pinned to the bottom of
/// the window. Each header opens its shelf above the bar, several at a time,
/// and the open shelves scroll in a capped area so the outline stays in view.
/// Search results already list every section, so the shelves hide while a
/// query is open, and a header closes the search. The sync status at the
/// bar's end refreshes on a click and lists sync errors in its tooltip.
#[component]
pub fn Shelves() -> Element {
    let state = use_context::<AppState>();
    let counts = use_memo(move || {
        let groups = state.groups.read();
        [
            groups.waiting.len(),
            groups.snoozed.len(),
            groups.settled.len(),
        ]
    })();
    let [waiting_count, snoozed_count, settled_count] = counts;
    let searching = use_memo(move || state.query.read().is_some())();
    let settled_shown = state.settled_shown;
    let sources = use_memo(move || state.inbox.read().sources.clone());
    let sources = sources.read();
    let sync = view::sync_label(&sources, (state.syncing)(), Timestamp::now());
    let sync_errors = view::sync_errors(&sources);
    let failed = !sync_errors.is_empty();
    let sync_title = if sync_errors.is_empty() {
        "Refresh now".to_owned()
    } else {
        sync_errors
    };
    let shown = match &*state.shelves.read() {
        Some(open) if !searching => Shelf::ALL
            .into_iter()
            .filter(|shelf| open.contains(shelf))
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    let toggles = [
        (Shelf::Waiting, waiting_count),
        (Shelf::Snoozed, snoozed_count),
        (Shelf::Settled, settled_count),
    ]
    .map(|(shelf, count)| (shelf, count, shown.contains(&shelf)));
    rsx! {
        div { class: "shrink-0 border-t border-border",
            if !shown.is_empty() {
                div {
                    class: "max-h-[38vh] overflow-y-auto",
                    "data-motion-scroll": "",
                    div { class: "work-outline mx-auto w-full max-w-[1100px] px-5",
                        for shelf in shown.iter().copied() {
                            ShelfList {
                                key: "{shelf.key()}",
                                shelf,
                                settled_shown,
                            }
                        }
                    }
                }
            }
            div { class: "work-outline mx-auto flex w-full max-w-[1100px] flex-wrap items-center gap-x-3 gap-y-1 px-5 py-1.5 text-xs text-muted",
                for (shelf, count, expanded) in toggles {
                    button {
                        r#type: "button",
                        class: "shelf-toggle",
                        aria_expanded: expanded,
                        aria_controls: if expanded { "shelf-{shelf.key()}" },
                        onclick: move |_| state.press_shelf(shelf),
                        "{shelf.title()}"
                        span { class: "tabular-nums", "{count}" }
                        span { class: "chevron",
                            Icon { glyph: Glyph::ChevronRight }
                        }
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
}

/// One open shelf: its name, then its items as the outline lists them.
/// Settled lists its most recent items a page at a time.
#[component]
fn ShelfList(shelf: Shelf, settled_shown: Signal<usize>) -> Element {
    let state = use_context::<AppState>();
    let threads =
        use_memo(move || navigator::shelf_rows(&state.groups.read(), shelf, &state.listed.read()));
    let threads = threads.read();
    let limit = if shelf == Shelf::Settled {
        settled_shown()
    } else {
        usize::MAX
    };
    let hidden = threads.len().saturating_sub(limit);
    let more = hidden.min(SETTLED_PAGE);
    let mut settled_shown = settled_shown;
    rsx! {
        section {
            id: "shelf-{shelf.key()}",
            class: "fade-in pb-1",
            aria_label: shelf.title(),
            h2 { class: "shelf-heading", "{shelf.title()}" }
            ul { class: "relative", "data-motion-list": "shelf-{shelf.key()}",
                for thread in threads.iter().take(limit) {
                    WorkItem { key: "{thread.id}", thread: Arc::clone(thread) }
                }
            }
            if threads.is_empty() {
                p { class: "px-1 py-2 text-muted", "Nothing here." }
            }
            if more > 0 {
                button {
                    r#type: "button",
                    class: "btn-text my-1 text-xs",
                    onclick: move |_| settled_shown += SETTLED_PAGE,
                    span { class: "inline-flex rotate-90",
                        Icon { glyph: Glyph::ChevronRight }
                    }
                    "Show {more} more"
                }
            }
        }
    }
}
