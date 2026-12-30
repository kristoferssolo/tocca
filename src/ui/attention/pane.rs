//! The main pane: the selected step with its source, the one action that takes
//! it, and what comes next; or a whole work item, when it asks for nothing or
//! the user opened all of it.

pub use crate::ui::attention::done_menu::Ending;
use crate::{
    domain::{Context, Thread},
    ui::{
        AppState,
        attention::{
            done_menu::DoneMenu,
            items,
            requests::{Kind, Request},
        },
        detail::{ContextActions, ContextPanel},
        icons::{Glyph, Icon},
        outline::{ItemDetail, PinButton, StartButton, StartFailure, use_read_after_dwell},
        send_eval,
        shortcuts::{focus, keymap::Command},
        view::{self, ContextIcon, StartKind},
    },
};
use dioxus::prelude::*;
use jiff::{Timestamp, tz::TimeZone};
use std::{borrow::Cow, iter, sync::Arc};

pub const PANE_ID: &str = "attention-pane";
const SOURCE_ID: &str = "attention-source";

/// Scrolls the pane to its top, unless something in it already took the
/// focus, such as the note field a key opened.
const FROM_TOP_SCRIPT: &str = "const pane = document.getElementById(await dioxus.recv()); \
    const active = document.activeElement; \
    if (pane !== null && (active === pane || !pane.contains(active))) \
    pane.closest('main')?.scrollTo({ top: 0 }); return true;";

/// Starts each step or item at its top, as the scroll area outlives them. A
/// sync leaves the one on show mounted, and so its place.
fn use_from_top() {
    use_effect(|| send_eval(FROM_TOP_SCRIPT, PANE_ID));
}

#[component]
pub fn WorkPane() -> Element {
    let state = use_context::<AppState>();
    let request = use_memo(move || state.attention.selected_request());
    let opened = use_memo(move || state.opened_thread());
    if let Some(thread) = opened() {
        return rsx! {
            div {
                id: PANE_ID,
                class: "attention-pane attention-whole",
                tabindex: "-1",
                role: "region",
                aria_label: "{thread.title}",
                "data-item": "{thread.id}",
                for thread in iter::once(Arc::clone(&thread)) {
                    WholeItem { key: "{thread.id}", thread }
                }
            }
        };
    }
    let Some(request) = request() else {
        let empty = if (state.unread_only)() {
            "Nothing unread."
        } else {
            "Nothing needs you."
        };
        return rsx! {
            p { class: "attention-pane text-muted", "{empty}" }
        };
    };
    rsx! {
        div {
            id: PANE_ID,
            class: "attention-pane",
            tabindex: "-1",
            role: "region",
            aria_label: request.summary(),
            "data-item": "{request.thread.id}",
            "data-request": "{request.id}",
            // A one-item keyed list, so another step starts with its own
            // forms and New divider.
            for request in iter::once(request.clone()) {
                Step { key: "{request.id}", request }
            }
        }
    }
}

/// A work item with all its sources, and where it stands.
#[component]
fn WholeItem(thread: Arc<Thread>) -> Element {
    use_from_top();
    let next = view::next_step(&thread, Timestamp::now(), &TimeZone::system());
    rsx! {
        h1 { class: "attention-heading", "{thread.title}" }
        p { class: "flex items-baseline gap-2 pt-1 pb-4 text-muted",
            ItemKey { thread: Arc::clone(&thread) }
            if let Some(next) = next {
                span { "{next.text}" }
            }
        }
        ItemDetail { id: "work-{thread.id}", thread }
    }
}

/// The short key of a work item, which opens its ticket or pull request.
/// Plain text when a source only mentions the ticket, as its URL is unknown.
#[component]
fn ItemKey(thread: Arc<Thread>) -> Element {
    let Some(key) = view::key(&thread) else {
        return rsx! {};
    };
    let class = "shrink-0 font-mono text-xs whitespace-nowrap";
    rsx! {
        if let Some(url) = view::key_url(&thread) {
            a {
                class: "{class} hover:text-text hover:underline",
                href: "{url}",
                "{key}"
            }
        } else {
            span { class, "{key}" }
        }
    }
}

#[component]
fn Step(request: Request) -> Element {
    use_from_top();
    let state = use_context::<AppState>();
    let thread = &request.thread;
    let sources = [request.context];
    use_read_after_dwell(
        thread.id.clone(),
        SOURCE_ID.to_owned(),
        view::readable_keys(thread, sources),
        view::latest_activity(thread, &sources),
    );
    let requests = state.attention.requests.read();
    let related = requests
        .iter()
        .filter(|other| other.thread.id == thread.id)
        .collect::<Vec<_>>();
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
        .filter(|other| other.id != request.id && other.context == request.context)
        .filter(|other| other.kind.ends_with_source())
        .map(|other| other.summary())
        .collect::<Vec<_>>();
    let actions = match &request.kind {
        Kind::Fix(action) => vec![action.clone()],
        Kind::FinishDraft => view::ready_actions(thread, &source.context),
        _ => Vec::new(),
    };
    let asks = match &source.context {
        Context::PullRequest(pr) => state.reviewers.change_leads(pr),
        _ => false,
    };
    let leads =
        asks || !actions.is_empty() || matches!((&request.kind, start), (Kind::Start, Some(_)));
    let later_start = start.filter(|_| request.kind != Kind::Start);
    let open_id = thread.id.clone();
    let open_tab = source_key.clone();
    let resume_id = thread.id.clone();
    rsx! {
        p { class: "attention-crumb",
            button {
                r#type: "button",
                class: "attention-title",
                "data-tip": "Open the whole work item",
                onclick: move |_| state.go_to(&open_id, Some(open_tab.clone())),
                "{thread.title}"
            }
            ItemKey { thread: Arc::clone(thread) }
        }
        h1 { class: "attention-heading", {request.label()} }
        Quotes { request: request.clone() }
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
        div { class: "flex flex-wrap items-center gap-2 pt-5",
            ContextActions { context: source.context.clone(), actions }
            if let (Kind::Start, Some(kind)) = (&request.kind, start) {
                StartButton { id: thread.id.clone(), kind, primary: true }
            }
            OpenSource { context: source.context.clone(), primary: !leads }
            DoneMenu {
                id: thread.id.clone(),
                item_key,
                requests: related.len(),
                asked: thread.asked.is_some(),
                ending,
                also_ends,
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
            span { class: "ml-auto flex items-center gap-0.5",
                if let Some(kind) = later_start {
                    StartButton { id: thread.id.clone(), kind }
                }
                PinButton { id: thread.id.clone() }
            }
        }
        StartFailure { id: thread.id.clone(), kind: start.unwrap_or(StartKind::Move) }
        NextStep { id: request.id.clone() }
        Sources { thread: Arc::clone(thread), current: request.context }
    }
}

/// What the step answers, ahead of a ticket, whose description and other
/// comments would bury it. Other sources open with it already.
#[component]
fn Quotes(request: Request) -> Element {
    let buried = request
        .source()
        .is_some_and(|source| matches!(source.context, Context::Ticket(_)));
    if !buried || request.lines.is_empty() {
        return rsx! {};
    }
    rsx! {
        blockquote { class: "attention-quotes",
            for (index, line) in request.lines.into_iter().enumerate() {
                p { key: "{index}",
                    if let Some(author) = line.author {
                        span { class: "text-muted", "{author}: " }
                    }
                    "{line.text}"
                }
            }
            if request.more > 0 {
                p { class: "text-muted", "{request.more} earlier" }
            }
        }
    }
}

/// Goes on to the step after `id` without finishing it, and names the work
/// item when that is another one.
#[component]
fn NextStep(id: String) -> Element {
    let state = use_context::<AppState>();
    let next = use_memo(use_reactive!(|id| {
        let items = state.attention.items.read();
        let next = items::after(&items, &id)?;
        let here = items::steps(&items).find(|step| step.id == id)?;
        let label = if next.thread.id == here.thread.id {
            next.label()
        } else {
            next.thread.title.clone()
        };
        Some((next.id.clone(), label))
    }));
    rsx! {
        p { class: "attention-next",
            if let Some((next, label)) = next() {
                "Next: "
                button {
                    r#type: "button",
                    onclick: move |_| {
                        state.select_request(&next);
                        focus(PANE_ID.to_owned());
                    },
                    "{label}"
                }
            } else {
                "This is the last one."
            }
        }
    }
}

/// The other sources of the work item with where each stands, and the ticket
/// that blocks it. Each opens the whole item on that source.
#[component]
fn Sources(thread: Arc<Thread>, current: usize) -> Element {
    let state = use_context::<AppState>();
    let blocked = view::thread_blocked_by(&thread);
    let others = thread
        .contexts
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != current)
        .map(|(_, entry)| {
            let context = &entry.context;
            (
                context.key(),
                ContextIcon::for_context(context),
                view::place(context),
                view::context_status(entry).into_owned(),
            )
        })
        .collect::<Vec<_>>();
    if others.is_empty() && blocked.is_none() {
        return rsx! {};
    }
    rsx! {
        div { class: "attention-sources",
            h2 { class: "text-muted", "Also in this item" }
            if let Some(blocked) = blocked {
                p { class: "text-pr-closed", "{blocked}" }
            }
            ul {
                for (key, icon, place, status) in others {
                    li { key: "{key}",
                        button {
                            r#type: "button",
                            class: "attention-source",
                            onclick: {
                                let id = thread.id.clone();
                                move |_| state.go_to(&id, Some(key.clone()))
                            },
                            span { class: icon.app_class(),
                                Icon { glyph: icon.into() }
                            }
                            span { class: "min-w-0 flex-1 truncate", "{place}" }
                            span { class: "shrink-0 text-muted", "{status}" }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::ContextStatus,
        ui::{
            attention::tests::ELZA,
            tests::{Screen, fixture_threads},
            view::Undo,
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
}
