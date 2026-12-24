//! The selected request: its source as the outline shows it, the one Done
//! button whose menu holds every way to put the work away, and what else the
//! work item asks.

pub use crate::ui::attention::done_menu::Ending;
use crate::{
    domain::Context,
    ui::{
        AppState,
        attention::{
            done_menu::DoneMenu,
            requests::{Kind, Request},
        },
        detail::{ActionButtons, ContextPanel},
        icons::{Glyph, Icon},
        outline::{PinButton, StartButton, StartFailure, use_read_after_dwell},
        shortcuts::{focus, keymap::Command},
        view::{self, StartKind},
    },
};
use dioxus::prelude::*;
use std::{borrow::Cow, iter, sync::Arc};

pub const PANE_ID: &str = "attention-reading";
/// The narrow window's way back to the list
pub const BACK_ID: &str = "attention-back";
const SOURCE_ID: &str = "attention-source";

#[component]
pub fn ReadingPane() -> Element {
    let state = use_context::<AppState>();
    let request = use_memo(move || state.attention.selected_request());
    let related = use_memo(move || {
        let Some(selected) = request() else {
            return Vec::new();
        };
        state
            .attention
            .requests
            .read()
            .iter()
            .filter(|other| other.thread.id == selected.thread.id && other.id != selected.id)
            .cloned()
            .collect::<Vec<_>>()
    });
    let Some(request) = request() else {
        return rsx! {};
    };
    let reading = (state.attention.reading)();
    let aria_label = request.summary();
    let item_id = request.thread.id.to_string();
    let request_id = request.id.clone();
    let focus_id = request.id.clone();
    let press_id = request.id.clone();
    let related = related();
    rsx! {
        div {
            id: PANE_ID,
            class: "attention-reading",
            tabindex: "-1",
            role: "region",
            aria_label: "{aria_label}",
            "data-item": "{item_id}",
            "data-request": "{request_id}",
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
            for (request, related) in iter::once((request, related)) {
                Reading {
                    key: "{request.id}",
                    request,
                    related,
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
    let item_key = view::key(thread).map(Cow::into_owned);
    let start = view::start_kind(thread);
    let ending = Ending::of(&request);
    let ends = ending.is_some();
    let also_ends = related
        .iter()
        .filter(|other| other.context == request.context && other.kind.ends_with_source())
        .map(Request::summary)
        .collect::<Vec<_>>();
    let actions = match &request.kind {
        Kind::Fix(action) => vec![action.clone()],
        Kind::FinishDraft => view::ready_actions(thread, &source.context),
        _ => Vec::new(),
    };
    let leads = !actions.is_empty() || matches!((&request.kind, start), (Kind::Start, Some(_)));
    let later_start = start.filter(|_| request.kind != Kind::Start);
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
                if let Some(key) = &item_key {
                    span { class: "request-key", "{key}" }
                }
            }
            div { id: SOURCE_ID,
                ContextPanel {
                    thread: Arc::clone(thread),
                    index: request.context,
                    context_key: source_key,
                    show_icon: true,
                    show_fix: false,
                    show_done: !ends,
                }
            }
            div { class: "flex flex-wrap items-center gap-2 pt-4",
                ActionButtons { actions }
                if let (Kind::Start, Some(kind)) = (&request.kind, start) {
                    StartButton { id: thread.id.clone(), kind, primary: true }
                }
                DoneMenu {
                    id: thread.id.clone(),
                    item_key,
                    requests: related.len().saturating_add(1),
                    asked: thread.asked.is_some(),
                    primary: ends && !leads,
                    ending,
                    also_ends,
                }
                OpenSource { context: source.context.clone(), primary: !ends && !leads }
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
                span { class: "ml-auto flex items-center gap-0.5",
                    if let Some(kind) = later_start {
                        StartButton { id: thread.id.clone(), kind }
                    }
                    PinButton { id: thread.id.clone() }
                }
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
        domain::{ContextStatus, Thread, ThreadState},
        ui::{
            attention::tests::{ELZA, HOLDS, RIHARDS},
            tests::{Screen, details_of, fixture_threads},
            view::{Section, Undo},
        },
    };
    use claims::{assert_none, assert_some, assert_some_eq};
    use rstest::rstest;

    /// Done replaces a status the user set by hand, so Undo has to put that
    /// status back: clearing it instead would leave a source that only the
    /// status put on the list off it.
    #[rstest]
    #[case::put_on_the_list_by_hand(Some(ContextStatus::NeedsReply))]
    #[case::asking_by_itself(None)]
    fn undoing_done_restores_the_status_the_source_had(#[case] manual: Option<ContextStatus>) {
        let threads = fixture_threads()
            .into_iter()
            .filter(|thread| thread.title == "Payment holds API")
            .map(|mut thread| {
                for entry in &mut thread.contexts {
                    entry.manual = manual;
                }
                thread
            })
            .collect();
        let mut screen = Screen::start(threads);
        screen.select(ELZA);
        let request = assert_some!(screen.state.attention.selected_request());
        let ending = assert_some!(Ending::of(&request));
        assert_eq!(ending.restores, manual);

        let state = screen.state;
        let context = ending.context.clone();
        screen.in_runtime(|| {
            let mut toast = state.toast;
            let undo = Undo::Source {
                context: context.clone(),
                restores: ending.restores,
            };
            toast
                .write()
                .show(ending.text.clone(), ending.returns, undo);
            state.undo();
        });
        assert_some_eq!(state.pending_status.peek().as_ref(), &context);
        assert!(!state.toast.peek().visible);
    }

    #[test]
    fn a_fix_outlives_its_source_so_done_ends_nothing() {
        let mut screen = Screen::start(fixture_threads());
        screen.select("Move to In review");
        let request = assert_some!(screen.state.attention.selected_request());
        assert_none!(Ending::of(&request));
    }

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
    fn a_draft_leads_with_marking_it_ready_and_sharing_it() {
        let threads = fixture_threads()
            .into_iter()
            .filter(|thread| thread.title == "VAT rounding on credit notes")
            .map(|thread| Thread {
                state: ThreadState::Inbox,
                waiting: None,
                ..thread
            })
            .collect();
        let mut screen = Screen::start(threads);
        let html = screen.select("Finish draft #214");
        let (_, pane) = assert_some!(html.split_once(r#"id="attention-reading""#));
        let (pane, _) = assert_some!(pane.split_once(r#"id="rail""#));
        assert_eq!(
            pane.matches(">Mark ready and share</button>").count(),
            1,
            "{pane}"
        );
        assert_eq!(pane.matches("btn-primary").count(), 1, "{pane}");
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
        assert_eq!(pane.matches(">Done<").count(), 1, "{pane}");
        assert!(pane.contains("aria-haspopup=\"menu\""), "{pane}");
        assert!(!pane.contains("data-tip=\"Done with this source"), "{pane}");

        let id = screen.id("Dace, QA environment data");
        let html = screen.after(|state| state.toggle_snooze_menu(format!("done-{id}")));
        let (_, pane) = assert_some!(html.split_once(r#"id="attention-reading""#));
        assert!(!pane.contains("Done with this"), "{pane}");
        assert!(pane.contains("Done with the whole work item"), "{pane}");
    }

    #[test]
    fn done_ends_the_source_and_its_menu_holds_the_other_ways_with_their_return() {
        let mut screen = Screen::start(fixture_threads());
        let html = screen.select(ELZA);
        let (_, pane) = assert_some!(html.split_once(r#"id="attention-reading""#));
        assert!(pane.contains("Done</button>"), "{pane}");
        for gone in [
            "Settle</button>",
            "Work item",
            "Waiting</button>",
            ">Snooze<",
        ] {
            assert!(!pane.contains(gone), "{gone} in {pane}");
        }
        assert!(!pane.contains(r#"role="menu""#), "{pane}");

        let id = screen.id(HOLDS);
        let html = screen.after(|state| state.toggle_snooze_menu(format!("done-{id}")));
        let (_, pane) = assert_some!(html.split_once(r#"id="attention-reading""#));
        let rows = [
            "Done with this",
            "Back when someone @mentions you there",
            "Done with all ",
            view::ITEM_RETURNS,
            "Waiting on a reply",
            "Snooze…",
            view::SNOOZE_RETURNS,
        ];
        let positions = rows
            .iter()
            .map(|row| pane.find(row).unwrap_or_else(|| panic!("{row} in {pane}")))
            .collect::<Vec<_>>();
        assert!(positions.is_sorted(), "{pane}");
        assert!(pane.contains(&format!(r#"id="done-{id}-3""#)), "{pane}");

        // Snooze… swaps the menu for the presets, which the Snooze key opens too.
        let html = screen.after(|state| state.toggle_snooze_menu(format!("snooze-detail-{id}")));
        let (_, pane) = assert_some!(html.split_once(r#"id="attention-reading""#));
        assert!(!pane.contains("Waiting on a reply"), "{pane}");
        assert!(pane.contains("Custom…"), "{pane}");
        assert!(
            pane.contains(&format!(r#"aria-labelledby="done-{id}-trigger""#)),
            "{pane}"
        );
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
