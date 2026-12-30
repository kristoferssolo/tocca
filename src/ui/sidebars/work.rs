//! The work in the left sidebar: the user's moves, one row per work item whose
//! steps unfold under it, and the items on each shelf.

use crate::{
    domain::{Thread, ThreadId},
    ui::{
        AppState,
        attention::{
            items::Item,
            requests::{Kind, Request},
            selection::{row_id, step_id},
        },
        icons::{Glyph, Icon},
        navigator::SETTLED_PAGE,
        outline::is_marked,
        shortcuts::keymap::Command,
        sidebars::{Fold, UnreadMark},
        snooze::{MenuKind, SnoozeMenu},
        time,
        view::{self, ContextIcon, Shelf},
    },
};
use dioxus::prelude::*;
use jiff::{Timestamp, tz::TimeZone};
use std::{cell::RefCell, rc::Rc, sync::Arc};

/// The items that are the user's move
#[component]
pub(super) fn Moves() -> Element {
    let state = use_context::<AppState>();
    let items = state.attention.items.read();
    let unread_only = (state.unread_only)();
    let any_unread = use_memo(move || !state.groups.read().unread.is_empty())();
    let filter = if unread_only {
        "Show all"
    } else {
        "Show only unread"
    };
    let now = Timestamp::now();
    rsx! {
        section { aria_label: "Your move",
            h2 { class: "side-heading",
                "Your move"
                span { class: "nav-count", "{items.len()}" }
                span { class: "ml-auto flex items-center gap-0.5",
                    if unread_only && any_unread {
                        button {
                            r#type: "button",
                            class: "btn-icon",
                            "data-tip": state.shortcuts.tip("Mark all read", Command::MarkAllRead),
                            aria_label: "Mark all read",
                            onclick: move |_| state.mark_all_read(),
                            Icon { glyph: Glyph::Check }
                        }
                    }
                    button {
                        r#type: "button",
                        class: "btn-icon",
                        class: if unread_only { "text-blue" },
                        "data-tip": state.shortcuts.tip(filter, Command::UnreadOnly),
                        aria_label: "Only unread",
                        aria_pressed: unread_only,
                        onclick: move |_| state.toggle_unread_only(),
                        Icon { glyph: Glyph::Mail }
                    }
                }
            }
            ul { class: "relative", "data-motion-list": "your-move",
                for item in items.iter() {
                    MoveRow {
                        key: "{item.thread.id}",
                        age: time::age(item.at(), now),
                        item: item.clone(),
                    }
                }
            }
            if items.is_empty() {
                p { class: "side-empty",
                    if unread_only {
                        "Nothing unread."
                    } else {
                        "Nothing needs you."
                    }
                }
            }
        }
    }
}

/// The items that are not the user's move, by shelf
#[component]
pub(super) fn Shelves() -> Element {
    rsx! {
        for shelf in Shelf::ALL {
            ShelfSection { key: "{shelf.key()}", shelf }
        }
    }
}

/// The color and glyph that say what a step is about
fn step_mark(step: &Request) -> (&'static str, Glyph) {
    match step.kind {
        Kind::FixChecks => ("text-pr-closed", Glyph::CircleX),
        Kind::FollowUp => ("text-blue", Glyph::Bell),
        _ => (step.icon.app_class(), step.icon.into()),
    }
}

/// The color and glyph of an item's first source
fn thread_mark(thread: &Thread) -> (&'static str, Glyph) {
    thread
        .contexts
        .first()
        .map_or(("text-muted", Glyph::List), |entry| {
            let icon = ContextIcon::for_context(&entry.context);
            (icon.app_class(), icon.into())
        })
}

/// An item that is the user's move: its title, and how many steps it asks
/// for or how long ago it asked. The item on show unfolds its steps.
#[component]
fn MoveRow(item: Item, age: String) -> Element {
    let state = use_context::<AppState>();
    let id = item.thread.id.clone();
    let shown = use_shown(&id);
    let selected = use_memo(move || state.attention.selected_request().map(|step| step.id))();
    let current = selected.filter(|_| shown);
    let (tint, glyph) = item
        .steps
        .first()
        .map_or_else(|| thread_mark(&item.thread), step_mark);
    let aside = match item.steps.len() {
        0 | 1 => age,
        count => format!("{count} steps"),
    };
    let request = current
        .clone()
        .or_else(|| item.steps.first().map(|step| step.id.clone()));
    let finished = use_finished(&id, shown);
    let open_tab = use_open_tab(&item.thread);
    let tickets = item
        .tickets()
        .map(|(index, ticket)| (index, ticket.key.to_string(), ticket.status.clone()))
        .collect::<Vec<_>>();
    let now = Timestamp::now();
    rsx! {
        li {
            class: "side-item",
            "data-item": "{id}",
            "data-request": request,
            "data-shown": shown.then_some(""),
            RowBar {
                thread: Arc::clone(&item.thread),
                unfolded: true,
                shown,
                tint,
                glyph,
                aside,
                dim: false,
            }
            if !(item.steps.is_empty() && finished.is_empty() && tickets.is_empty()) {
                Fold { open: shown,
                    ul { class: "side-steps", aria_label: "Steps",
                        for (index, key, status) in tickets {
                            li { key: "ticket-{key}",
                                TicketRow {
                                    thread: Arc::clone(&item.thread),
                                    index,
                                    label: key,
                                    status,
                                    open_tab: open_tab.clone(),
                                }
                            }
                        }
                        for (step, label) in finished {
                            li {
                                key: "{step}",
                                class: "side-step side-step-done",
                                Icon { glyph: Glyph::Check }
                                span { class: "sr-only", "Finished: " }
                                span { class: "truncate", "{label}" }
                            }
                        }
                        for step in item.steps.iter() {
                            li { key: "{step.id}",
                                StepRow {
                                    shown,
                                    current: current.as_ref() == Some(&step.id),
                                    age: time::age(step.at, now),
                                    step: step.clone(),
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A step of an item, which has its id only while the item is `shown`: the
/// scripts that focus a row wait for its id, and a folded one takes no focus.
#[component]
fn StepRow(step: Request, shown: bool, current: bool, age: String) -> Element {
    let state = use_context::<AppState>();
    let label = step.label();
    let Request {
        id,
        thread,
        context,
        place,
        unread,
        ..
    } = step;
    rsx! {
        button {
            r#type: "button",
            id: shown.then(|| step_id(&id)),
            class: "side-step",
            "data-request": "{id}",
            aria_current: current.then_some("step"),
            onclick: move |_| {
                state.select_request(&id);
                state.close_drawer();
            },
            oncontextmenu: move |event| {
                event.prevent_default();
                event.stop_propagation();
                let at = event.client_coordinates();
                state.open_menu(at.x, at.y, view::readable_keys(&thread, [context]), unread);
            },
            span { class: "min-w-0 flex-1 truncate",
                UnreadMark { unread }
                "{label}"
                if let Some(place) = place {
                    span { class: "side-place", " {place}" }
                }
            }
            span { class: "side-aside", "{age}" }
        }
    }
}

/// A ticket of an item, which opens the whole item on it. It is no step, so
/// `data-source` names it to the keys instead of a request.
#[component]
fn TicketRow(
    thread: Arc<Thread>,
    index: usize,
    label: String,
    status: String,
    open_tab: Option<String>,
) -> Element {
    let state = use_context::<AppState>();
    let Some(entry) = thread.contexts.get(index) else {
        return rsx! {};
    };
    let tab = entry.context.key();
    let unread = entry.unread.is_some();
    let current = open_tab.as_ref() == Some(&tab);
    let id = thread.id.clone();
    let icon = ContextIcon::for_context(&entry.context);
    rsx! {
        button {
            r#type: "button",
            class: "side-step",
            "data-source": "{tab}",
            aria_current: current.then_some("true"),
            onclick: move |_| state.go_to(&id, Some(tab.clone())),
            oncontextmenu: move |event| {
                event.prevent_default();
                event.stop_propagation();
                let at = event.client_coordinates();
                state.open_menu(at.x, at.y, view::readable_keys(&thread, [index]), unread);
            },
            span { class: "inline-flex {icon.app_class()}",
                Icon { glyph: icon.into() }
            }
            span { class: "min-w-0 flex-1 truncate",
                UnreadMark { unread }
                "{label}"
            }
            span { class: "side-aside", "{status}" }
        }
    }
}

/// The tab of `thread` on show while the main pane shows it as a whole
fn use_open_tab(thread: &Arc<Thread>) -> Option<String> {
    let state = use_context::<AppState>();
    let thread = Arc::clone(thread);
    use_memo(use_reactive!(|thread| {
        let opened = state.attends().then(|| state.opened_thread()).flatten()?;
        if opened.id != thread.id {
            return None;
        }
        let tabs = view::tabs(&thread);
        let chosen = state.tabs.read().get(&thread.id).cloned();
        let active = view::active_tab(&thread, &tabs, chosen.as_deref(), false);
        tabs.get(active).map(|tab| tab.key.clone())
    }))()
}

/// The finished steps of item `id` while it is `shown`, and from then on the
/// last ones it had, so that they fold away with its other steps.
fn use_finished(id: &ThreadId, shown: bool) -> Vec<(String, String)> {
    let state = use_context::<AppState>();
    let last = use_hook(|| Rc::new(RefCell::new(Vec::new())));
    if shown {
        last.replace(state.attention.finished(id));
    }
    last.borrow().clone()
}

/// Whether the main pane shows item `id`
fn use_shown(id: &ThreadId) -> bool {
    let state = use_context::<AppState>();
    let id = id.clone();
    use_memo(move || state.attends() && state.attended().as_ref() == Some(&id))()
}

/// An item's line: its title, with `aside` at the end until hovering or
/// focusing the line swaps it for the ways to put the item away. It has its id
/// only while `unfolded`, as [`StepRow`] does.
#[component]
fn RowBar(
    thread: Arc<Thread>,
    unfolded: bool,
    shown: bool,
    tint: &'static str,
    glyph: Glyph,
    aside: String,
    dim: bool,
) -> Element {
    let state = use_context::<AppState>();
    let unread = view::is_unread(&thread);
    let menu_thread = Arc::clone(&thread);
    let id = thread.id.clone();
    rsx! {
        div { class: "side-bar",
            button {
                r#type: "button",
                id: unfolded.then(|| row_id(&id)),
                class: "side-hit",
                class: if dim { "side-dim" },
                aria_current: shown.then_some("true"),
                aria_keyshortcuts: state.shortcuts.aria(Command::ToggleRead),
                title: "{thread.title}",
                onclick: move |_| {
                    state.select_item(&id);
                    state.close_drawer();
                },
                oncontextmenu: move |event| {
                    event.prevent_default();
                    let at = event.client_coordinates();
                    let keys = view::readable_keys(&menu_thread, 0..menu_thread.contexts.len());
                    state.open_menu(at.x, at.y, keys, unread);
                },
                span { class: "inline-flex {tint}",
                    Icon { glyph }
                }
                span { class: "min-w-0 flex-1 truncate",
                    UnreadMark { unread }
                    "{thread.title}"
                }
                span { class: "side-aside", "{aside}" }
            }
            RowTools { thread: Arc::clone(&thread) }
        }
    }
}

/// Snooze and Settle for open work, Resume instead of Snooze for a wait set
/// by hand, or Back to inbox for a snoozed or settled item
#[component]
fn RowTools(thread: Arc<Thread>) -> Element {
    let state = use_context::<AppState>();
    let id = thread.id.clone();
    let marked = is_marked(thread.state);
    let resumes = marked || Shelf::of(thread.state).is_some() && thread.waiting.is_some();
    let (resume_id, settle_id) = (id.clone(), id.clone());
    let resume = if marked { "Back to inbox" } else { "Resume" };
    rsx! {
        span { class: "side-tools",
            if resumes {
                button {
                    r#type: "button",
                    class: "btn-icon",
                    "data-tip": state.shortcuts.tip(resume, Command::Reopen),
                    aria_label: "{resume}: {thread.title}",
                    onclick: move |_| state.reopen(resume_id.clone()),
                    Icon { glyph: Glyph::Undo }
                }
            } else {
                SnoozeMenu {
                    id: id.clone(),
                    menu_id: format!("snooze-side-{id}"),
                    labelled: false,
                    kind: MenuKind::Snooze,
                    title: thread.title.clone(),
                }
            }
            if !marked {
                button {
                    r#type: "button",
                    class: "btn-icon",
                    "data-tip": state.shortcuts.tip("Settle", Command::Settle),
                    aria_label: "Settle {thread.title}",
                    onclick: move |_| state.settle(settle_id.clone()),
                    Icon { glyph: Glyph::Check }
                }
            }
        }
    }
}

/// A shelf that folds: its name and count, and its items while it is open.
/// Settled lists its most recent items a page at a time.
#[component]
fn ShelfSection(shelf: Shelf) -> Element {
    let state = use_context::<AppState>();
    let threads = use_memo(move || state.groups.read().shelf(shelf).to_vec());
    let threads = threads.read();
    let open = use_memo(move || {
        let shelves = state.shelves.read();
        shelves.as_ref().is_some_and(|open| open.contains(&shelf))
    })();
    let limit = if shelf == Shelf::Settled {
        (state.settled_shown)()
    } else {
        usize::MAX
    };
    let more = threads.len().saturating_sub(limit).min(SETTLED_PAGE);
    let mut settled_shown = state.settled_shown;
    let now = Timestamp::now();
    let zone = TimeZone::system();
    rsx! {
        section { id: "shelf-{shelf.key()}", aria_label: shelf.title(),
            h2 {
                button {
                    r#type: "button",
                    class: "side-heading side-fold",
                    aria_expanded: open,
                    onclick: move |_| state.press_shelf(shelf),
                    "{shelf.title()}"
                    span { class: "nav-count", "{threads.len()}" }
                    span { class: "chevron ml-auto inline-flex",
                        Icon { glyph: Glyph::ChevronRight }
                    }
                }
            }
            Fold { open,
                ul {
                    class: "relative",
                    "data-motion-list": "shelf-{shelf.key()}",
                    for thread in threads.iter().take(limit) {
                        ShelfRow {
                            key: "{thread.id}",
                            unfolded: open,
                            aside: shelf_aside(thread, shelf, now, &zone),
                            thread: Arc::clone(thread),
                        }
                    }
                }
                if threads.is_empty() {
                    p { class: "side-empty", "Nothing here." }
                }
                if more > 0 {
                    button {
                        r#type: "button",
                        class: "btn-text mx-1.5 my-1 text-xs",
                        onclick: move |_| settled_shown += SETTLED_PAGE,
                        "Show {more} more"
                    }
                }
            }
        }
    }
}

/// What the row of an item on `shelf` ends with: who or what it waits for,
/// or when it left
fn shelf_aside(thread: &Thread, shelf: Shelf, now: Timestamp, zone: &TimeZone) -> String {
    if shelf == Shelf::Settled {
        return time::age(thread.updated_at, now);
    }
    view::next_step(thread, now, zone).map_or_default(|next| next.text)
}

#[component]
fn ShelfRow(thread: Arc<Thread>, unfolded: bool, aside: String) -> Element {
    let shown = use_shown(&thread.id);
    let (tint, glyph) = thread_mark(&thread);
    rsx! {
        li {
            class: "side-item",
            "data-item": "{thread.id}",
            "data-shown": shown.then_some(""),
            RowBar {
                thread: Arc::clone(&thread),
                unfolded,
                shown,
                tint,
                glyph,
                aside,
                dim: true,
            }
        }
    }
}
