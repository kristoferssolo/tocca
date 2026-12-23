//! The selected request: its source as the outline shows it, the one Done
//! button whose menu holds every way to put the work away, and what else the
//! work item asks.

use crate::{
    domain::{Context, ContextStatus, ThreadId},
    ui::{
        AppState,
        attention::requests::{Kind, Request},
        detail::{ActionButtons, ContextPanel},
        icons::{Glyph, Icon},
        outline::{PinButton, StartButton, StartFailure, use_read_after_dwell},
        shortcuts::{focus, keymap::Command},
        snooze::{MenuKind, SnoozeMenuPopup, step_focus},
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
    let focus_id = request.id.clone();
    let press_id = request.id.clone();
    let related = related();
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

/// The source a press of Done ends, with the request it asks
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ending {
    context: String,
    /// The status the user set on it by hand, which Undo puts back. It may be
    /// all that put the source on the list.
    restores: Option<ContextStatus>,
    /// The Undo toast's text
    text: String,
    returns: Option<&'static str>,
}

impl Ending {
    /// What Done on `request` ends, unless the request outlives its source,
    /// as a fix does.
    pub fn of(request: &Request) -> Option<Self> {
        let source = request.source()?;
        request.kind.ends_with_source().then(|| Self {
            context: source.context.key(),
            restores: source.manual,
            text: format!("Done: {}", request.summary()),
            returns: view::source_returns(&source.context),
        })
    }
}

impl AppState {
    /// Marks the source of `ending` done and offers Undo, which puts back the
    /// status the user had set on it.
    pub fn end(self, ending: Ending) {
        self.done_with(ending.context, ending.restores, ending.text, ending.returns);
    }
}

/// Done, and beside it the menu of every other way to put the work away,
/// each with what brings it back. Done ends the source in `ending` and leaves
/// the rest of the work item, with the requests in `also_ends` that share
/// it; without one, as for a fix or a note, the button only opens the menu.
/// `requests` counts what the item asks, this one included, and `asked` says
/// the user's own question has no reply yet.
///
/// The snooze presets open from the same button, so the Snooze key lands
/// here too.
#[component]
fn DoneMenu(
    id: ThreadId,
    item_key: Option<String>,
    requests: usize,
    asked: bool,
    primary: bool,
    ending: Option<Ending>,
    also_ends: Vec<String>,
) -> Element {
    let state = use_context::<AppState>();
    let menu = format!("done-{id}");
    let presets = format!("snooze-detail-{id}");
    let trigger = format!("{menu}-trigger");
    let (menu_for, presets_for) = (menu.clone(), presets.clone());
    let open = use_memo(move || {
        let shown = state.snooze_menu.read();
        match shown.as_deref() {
            Some(shown) if shown == menu_for => Some(false),
            Some(shown) if shown == presets_for => Some(true),
            _ => None,
        }
    })();
    let pending_for = ending.as_ref().map(|ending| ending.context.clone());
    let pending = use_memo(move || {
        let pending = state.pending_status.read();
        pending.is_some() && *pending == pending_for
    })();
    let tip = ending.as_ref().map(|_| {
        let label = if also_ends.is_empty() {
            "Done with this source".to_owned()
        } else {
            format!("Also clears: {}", also_ends.join(", "))
        };
        state.shortcuts.tip(&label, Command::TabDone)
    });
    let class = if primary {
        "btn btn-small btn-primary"
    } else {
        "btn btn-small"
    };
    let toggle_for = menu.clone();
    let toggle = move |_| state.toggle_snooze_menu(toggle_for.clone());
    rsx! {
        span { class: "snooze-anchor done-anchor",
            span { class: "btn-split", "data-open": open.is_some().then_some(""),
                if let Some(ending) = ending.clone() {
                    button {
                        r#type: "button",
                        class,
                        "data-tip": tip,
                        disabled: pending,
                        onclick: move |_| state.end(ending.clone()),
                        Icon { glyph: Glyph::Check }
                        "Done"
                    }
                    button {
                        r#type: "button",
                        id: "{trigger}",
                        class,
                        aria_label: "Other ways to put this away",
                        aria_haspopup: "menu",
                        aria_expanded: open.is_some(),
                        onclick: toggle,
                        Caret {}
                    }
                } else {
                    button {
                        r#type: "button",
                        id: "{trigger}",
                        class,
                        aria_haspopup: "menu",
                        aria_expanded: open.is_some(),
                        onclick: toggle,
                        Icon { glyph: Glyph::Check }
                        "Done"
                        Caret {}
                    }
                }
            }
            match open {
                Some(false) => rsx! {
                    DoneChoices {
                        id,
                        menu,
                        presets,
                        item_key,
                        requests,
                        asked,
                        ending,
                    }
                },
                Some(true) => rsx! {
                    SnoozeMenuPopup {
                        id,
                        menu_id: presets,
                        kind: MenuKind::Snooze,
                        clearable: false,
                        trigger,
                    }
                },
                None => rsx! {},
            }
        }
    }
}

#[component]
fn Caret() -> Element {
    rsx! {
        span { class: "inline-flex rotate-90",
            Icon { glyph: Glyph::ChevronRight }
        }
    }
}

/// The open Done menu: this source, the whole work item, then the two ways to
/// set it aside. Keys move through it as through the snooze presets.
#[component]
fn DoneChoices(
    id: ThreadId,
    menu: String,
    presets: String,
    item_key: Option<String>,
    requests: usize,
    asked: bool,
    ending: Option<Ending>,
) -> Element {
    let state = use_context::<AppState>();
    // A request that leaves while its menu is open, as after a live update,
    // must not leave the menu open for when it comes back.
    let open_menu = menu.clone();
    use_drop(move || {
        if state.snooze_menu.peek().as_deref() == Some(open_menu.as_str()) {
            state.close_snooze_menu();
        }
    });
    let whole = match (requests, &item_key) {
        (..=1, _) => "Done with the whole work item".to_owned(),
        (count, Some(key)) => format!("Done with all {count} on {key}"),
        (count, None) => format!("Done with all {count} here"),
    };
    let first = usize::from(ending.is_some());
    let rows = first.saturating_add(3);
    let (settle_id, wait_id) = (id.clone(), id);
    rsx! {
        div {
            class: "snooze-backdrop",
            "aria-hidden": "true",
            onclick: move |_| state.close_snooze_menu(),
        }
        div {
            id: "{menu}",
            role: "menu",
            aria_labelledby: "{menu}-trigger",
            class: "snooze-menu",
            if let Some(ending) = ending {
                Choice {
                    menu: menu.clone(),
                    index: 0,
                    rows,
                    label: "Done with this",
                    returns: ending.returns,
                    command: Command::TabDone,
                    onpick: move |()| {
                        state.close_snooze_menu();
                        state.end(ending.clone());
                    },
                }
            }
            Choice {
                menu: menu.clone(),
                index: first,
                rows,
                label: whole,
                returns: view::ITEM_RETURNS,
                command: Command::Settle,
                onpick: move |()| {
                    state.close_snooze_menu();
                    state.settle(settle_id.clone());
                },
            }
            div { role: "separator", class: "snooze-separator" }
            Choice {
                menu: menu.clone(),
                index: first.saturating_add(1),
                rows,
                label: "Waiting on a reply",
                returns: if asked { "Your question has no reply yet" } else { view::WAIT_RETURNS },
                command: Command::Wait,
                suggested: asked,
                onpick: move |()| {
                    state.close_snooze_menu();
                    state.wait(wait_id.clone(), None);
                },
            }
            Choice {
                menu: menu.clone(),
                index: first.saturating_add(2),
                rows,
                label: "Snooze…",
                returns: view::SNOOZE_RETURNS,
                command: Command::Snooze,
                onpick: move |()| state.toggle_snooze_menu(presets.clone()),
            }
        }
    }
}

/// One way to put the work away, with what `returns` it under the label and
/// the key that does the same from the list.
#[component]
fn Choice(
    menu: String,
    index: usize,
    rows: usize,
    label: String,
    returns: Option<&'static str>,
    command: Command,
    #[props(default)] suggested: bool,
    onpick: EventHandler<()>,
) -> Element {
    let state = use_context::<AppState>();
    let key = state.shortcuts.key(command);
    let trigger = format!("{menu}-trigger");
    rsx! {
        button {
            r#type: "button",
            role: "menuitem",
            id: "{menu}-{index}",
            class: "snooze-item menu-choice",
            tabindex: "-1",
            onclick: move |_| onpick.call(()),
            onkeydown: move |event| step_focus(&state, &event, index, rows, &menu, &trigger),
            span { class: "flex w-full items-baseline gap-4",
                span { class: "truncate", class: if suggested { "text-blue" }, "{label}" }
                if let Some(key) = key {
                    span { class: "snooze-when", "{key}" }
                }
            }
            if let Some(returns) = returns {
                span { class: "menu-returns", "{returns}" }
            }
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
        domain::{Thread, ThreadState},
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
