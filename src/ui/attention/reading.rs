//! The selected request: its source as the outline shows it, the controls for
//! that source, then those for the whole work item and what else it asks.

use crate::{
    domain::{Context, ContextStatus, Thread},
    ui::{
        AppState,
        attention::requests::{Kind, Request},
        detail::{ActionButton, ContextPanel},
        icons::{Glyph, Icon},
        outline::{MarkButtons, PinButton, StartButton, StartFailure, use_read_after_dwell},
        shortcuts::{focus, keymap::Command},
        view::{self, StartKind},
    },
};
use dioxus::prelude::*;
use std::{iter, sync::Arc};

pub const PANE_ID: &str = "attention-reading";
/// The narrow window's way back to the list
pub const BACK_ID: &str = "attention-back";
const SOURCE_ID: &str = "attention-source";

#[component]
pub fn ReadingPane() -> Element {
    let state = use_context::<AppState>();
    let request = use_memo(move || state.attention.selected_request());
    let Some(request) = request() else {
        return rsx! {};
    };
    let reading = (state.attention.reading)();
    let focus_id = request.id.clone();
    let press_id = request.id.clone();
    let related = state
        .attention
        .requests
        .read()
        .iter()
        .filter(|other| other.thread.id == request.thread.id && other.id != request.id)
        .cloned()
        .collect::<Vec<_>>();
    rsx! {
        div {
            id: PANE_ID,
            class: "attention-reading",
            tabindex: "-1",
            role: "region",
            aria_label: "{request.summary()}",
            "data-item": "{request.thread.id}",
            "data-request": "{request.id}",
            onfocusin: move |_| state.turn_to_request(&focus_id),
            onmousedown: move |_| state.turn_to_request(&press_id),
            if reading {
                button {
                    r#type: "button",
                    id: BACK_ID,
                    class: "btn-text attention-back",
                    onclick: move |_| state.leave_request(),
                    onkeydown: move |event| {
                        if event.key() == Key::Escape {
                            state.leave_request();
                        }
                    },
                    span { class: "inline-flex rotate-180",
                        Icon { glyph: Glyph::ChevronRight }
                    }
                    "Back to list"
                }
            }
            // A one-item keyed list, so another request starts at the top with
            // its own forms and New divider.
            for request in iter::once(&request) {
                Reading {
                    key: "{request.id}",
                    request: request.clone(),
                    related: related.clone(),
                }
            }
        }
    }
}

#[component]
fn Reading(request: Request, related: Vec<Request>) -> Element {
    let state = use_context::<AppState>();
    let thread = &request.thread;
    let sources = [request.context];
    use_read_after_dwell(
        thread.id.clone(),
        SOURCE_ID.to_owned(),
        view::readable_keys(thread, sources),
        view::latest_activity(thread, &sources),
    );
    let Some(source) = request.source() else {
        return rsx! {};
    };
    let source_key = source.context.key();
    let item_key = view::key(thread);
    let start = view::start_kind(thread);
    let ends = request.kind.ends_with_source();
    let also_ends = related
        .iter()
        .filter(|other| other.context == request.context && other.kind.ends_with_source())
        .map(Request::summary)
        .collect::<Vec<_>>();
    let open_id = thread.id.clone();
    let open_tab = source_key.clone();
    let resume_id = thread.id.clone();
    let related_title = item_key
        .as_ref()
        .map_or_else(|| "Also here".to_owned(), |key| format!("Also on {key}"));
    rsx! {
        div { class: "attention-scroll",
            div { class: "flex items-baseline gap-2",
                button {
                    r#type: "button",
                    class: "attention-title",
                    "data-tip": "Open the work item",
                    onclick: move |_| state.go_to(&open_id, Some(open_tab.clone())),
                    "{thread.title}"
                }
                if let Some(key) = item_key {
                    span { class: "request-key", "{key}" }
                }
            }
            div { id: SOURCE_ID,
                ContextPanel {
                    thread: Arc::clone(thread),
                    index: request.context,
                    context_key: source_key.clone(),
                    show_icon: true,
                    show_fix: false,
                    show_done: !ends,
                }
            }
            div { class: "flex flex-wrap items-center gap-2 pt-4",
                match (&request.kind, start) {
                    (Kind::Fix(action), _) => rsx! {
                        ActionButton { action: action.clone() }
                        OpenSource { context: source.context.clone(), primary: false }
                    },
                    (Kind::Start, Some(kind)) => rsx! {
                        StartButton { id: thread.id.clone(), kind, primary: true }
                        OpenSource { context: source.context.clone(), primary: false }
                    },
                    _ => rsx! {
                        OpenSource { context: source.context.clone(), primary: true }
                    },
                }
                if ends {
                    DoneButton { context_key: source_key, also_ends }
                }
                if request.kind == Kind::FollowUp {
                    button {
                        r#type: "button",
                        class: "btn-icon btn-label",
                        "data-tip": state.shortcuts.tip("Stop waiting for a reply", Command::Reopen),
                        onclick: move |_| state.reopen(resume_id.clone()),
                        Icon { glyph: Glyph::Undo }
                        "Resume"
                    }
                }
            }
            ItemControls {
                thread: Arc::clone(thread),
                start: start.filter(|_| request.kind != Kind::Start),
            }
            StartFailure { id: thread.id.clone(), kind: start.unwrap_or(StartKind::Move) }
            if !related.is_empty() {
                h2 { class: "attention-group attention-related",
                    "{related_title}"
                    span { class: "nav-count", "{related.len()}" }
                }
                ul {
                    for other in related {
                        li { key: "{other.id}",
                            RelatedRow { request: other }
                        }
                    }
                }
            }
        }
    }
}

/// Opens the source where it lives. A note lives only here.
#[component]
fn OpenSource(context: Context, primary: bool) -> Element {
    let state = use_context::<AppState>();
    let Some(url) = view::context_url(&context) else {
        return rsx! {};
    };
    let app = match context {
        Context::Ticket(_) => "Jira",
        Context::PullRequest(_) => "GitHub",
        Context::Slack(_) | Context::Note(_) => "Slack",
    };
    rsx! {
        a {
            class: "btn btn-small",
            class: if primary { "btn-primary" },
            href: "{url}",
            aria_keyshortcuts: state.shortcuts.aria(Command::OpenInBrowser),
            "Open in {app}"
            Icon { glyph: Glyph::ArrowUpRight }
        }
    }
}

/// Marks the source done, which clears what it asks and nothing else on the
/// work item. `also_ends` are its other requests, which go with it.
#[component]
fn DoneButton(context_key: String, also_ends: Vec<String>) -> Element {
    let state = use_context::<AppState>();
    let pending_for = context_key.clone();
    let pending =
        use_memo(move || state.pending_status.read().as_deref() == Some(pending_for.as_str()))();
    let label = if also_ends.is_empty() {
        "Mark this source done".to_owned()
    } else {
        format!("Also clears: {}", also_ends.join(", "))
    };
    rsx! {
        button {
            r#type: "button",
            class: "btn-icon btn-label",
            "data-tip": state.shortcuts.tip(&label, Command::TabDone),
            disabled: pending,
            onclick: move |_| state.set_status(context_key.clone(), Some(ContextStatus::Done)),
            Icon { glyph: Glyph::Check }
            "Done"
        }
    }
}

/// What applies to the whole work item instead of the source above
#[component]
fn ItemControls(thread: Arc<Thread>, start: Option<StartKind>) -> Element {
    rsx! {
        div {
            class: "flex flex-wrap items-center gap-0.5 pt-2",
            role: "group",
            aria_label: "Whole work item",
            span { class: "pr-1.5 text-xs text-muted", "Work item" }
            if let Some(kind) = start {
                StartButton { id: thread.id.clone(), kind }
            }
            MarkButtons {
                id: thread.id.clone(),
                state: thread.state,
                waiting: thread.waiting,
                asked: thread.asked.is_some(),
            }
            PinButton { id: thread.id.clone() }
        }
    }
}

/// Another request of the same work item
#[component]
fn RelatedRow(request: Request) -> Element {
    let state = use_context::<AppState>();
    let summary = request.summary();
    rsx! {
        button {
            r#type: "button",
            class: "attention-related-row",
            onclick: move |_| {
                state.select_request(&request.id);
                focus(PANE_ID.to_owned());
            },
            span { class: request.icon.app_class(),
                Icon { glyph: request.icon.into() }
            }
            span { class: "min-w-0 flex-1 truncate", "{summary}" }
            span { class: "text-muted",
                Icon { glyph: Glyph::ChevronRight }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::ThreadState,
        ui::{
            attention::tests::{ELZA, HOLDS, RIHARDS},
            tests::{Screen, details_of, fixture_threads},
            view::Section,
        },
    };
    use claims::assert_some;

    #[test]
    fn selecting_a_request_reads_its_source_and_reaches_the_others() {
        let mut screen = Screen::start(fixture_threads());
        let html = screen.select(ELZA);

        let (_, pane) = assert_some!(html.split_once(r#"id="attention-reading""#));
        assert!(pane.contains("Open in Slack"), "{pane}");
        assert!(pane.contains("Does a hold also block refunds?"), "{pane}");
        assert!(pane.contains("Also on ORB-2108"), "{pane}");
        assert!(pane.contains(RIHARDS), "{pane}");
        assert!(html.contains(&details_of(HOLDS)), "{html}");
        assert_eq!(screen.active(), Some(screen.id(HOLDS)));

        let html = screen.select("Move to In review");
        let (_, pane) = assert_some!(html.split_once(r#"id="attention-reading""#));
        assert!(pane.contains("Open in Jira"), "{pane}");
        assert_eq!(
            pane.matches(">Move to In review</button>").count(),
            1,
            "the fix is offered once: {pane}"
        );
    }

    #[test]
    fn a_note_offers_no_done_as_the_engine_takes_none() {
        let threads = fixture_threads()
            .into_iter()
            .filter(|thread| thread.title == "Dace, QA environment data")
            .map(|thread| Thread {
                state: ThreadState::Inbox,
                ..thread
            })
            .collect();
        let mut screen = Screen::start(threads);
        let html = screen.after(|_| {});
        let (_, pane) = assert_some!(html.split_once(r#"id="attention-reading""#));
        let (pane, _) = assert_some!(pane.split_once(r#"id="rail""#));
        assert!(pane.contains("Settle</button>"), "{pane}");
        assert!(!pane.contains("Done</button>"), "{pane}");
    }

    #[test]
    fn opening_the_work_item_shows_it_in_my_work() {
        let mut screen = Screen::start(fixture_threads());
        let id = screen.id(HOLDS);
        screen.after(|state| state.go_to(&id, None));
        assert_eq!(*screen.state.section.peek(), Section::Inbox);
        assert_eq!(screen.active(), Some(id));
    }
}
