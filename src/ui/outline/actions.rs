//! Action buttons for work item rows and expanded detail toolbars.

use crate::{
    domain::{ThreadId, ThreadState, Waiting},
    ui::{
        AppState, Starting,
        icons::{Glyph, Icon},
        shortcuts::keymap::Command,
        snooze::{MenuKind, SnoozeMenu},
        view::StartKind,
    },
};
use dioxus::prelude::*;

pub const fn is_marked(state: ThreadState) -> bool {
    matches!(
        state,
        ThreadState::Snoozed { .. } | ThreadState::Settled { .. }
    )
}

/// Start for an item that asks something, then Snooze, Waiting, and Settle,
/// on hover or focus; Remind, then Resume for a wait set by hand or Snooze,
/// and Settle for a waiting item; or Back to inbox for a snoozed or settled
/// item.
#[component]
pub(super) fn RowActions(
    id: ThreadId,
    state: ThreadState,
    start: Option<StartKind>,
    waiting: Option<Waiting>,
    asked: bool,
) -> Element {
    let app = use_context::<AppState>();
    if state == ThreadState::Waiting {
        let reminder = waiting.and_then(|waiting| waiting.remind_at);
        let resume_id = id.clone();
        return rsx! {
            span { class: "row-actions",
                SnoozeMenu {
                    id: id.clone(),
                    menu_id: format!("remind-row-{id}"),
                    labelled: false,
                    kind: MenuKind::Remind,
                    reminder,
                }
                if waiting.is_some() {
                    button {
                        r#type: "button",
                        class: "btn-icon",
                        "data-tip": app.shortcuts.tip("Resume", Command::Reopen),
                        aria_label: "Resume",
                        onclick: move |_| app.reopen(resume_id.clone()),
                        Icon { glyph: Glyph::Undo }
                    }
                } else {
                    SnoozeMenu {
                        id: id.clone(),
                        menu_id: format!("snooze-row-{id}"),
                        labelled: false,
                    }
                }
                button {
                    r#type: "button",
                    class: "btn-icon btn-label",
                    "data-tip": app.shortcuts.tip("Settle", Command::Settle),
                    onclick: move |_| app.settle(id.clone()),
                    Icon { glyph: Glyph::Check }
                    "Settle"
                }
            }
        };
    }
    if is_marked(state) {
        return rsx! {
            span { class: "row-actions",
                button {
                    r#type: "button",
                    class: "btn-icon",
                    "data-tip": app.shortcuts.tip("Back to inbox", Command::Reopen),
                    aria_label: "Back to inbox",
                    onclick: move |_| app.reopen(id.clone()),
                    Icon { glyph: Glyph::Undo }
                }
            }
        };
    }
    let start_id = id.clone();
    rsx! {
        span { class: "row-actions",
            if let Some(kind) = start {
                StartButton { id: start_id, kind }
            }
            SnoozeMenu {
                id: id.clone(),
                menu_id: format!("snooze-row-{id}"),
                labelled: false,
            }
            WaitButton { id: id.clone(), labelled: false, suggested: asked }
            button {
                r#type: "button",
                class: "btn-icon btn-label",
                "data-tip": app.shortcuts.tip("Settle", Command::Settle),
                onclick: move |_| app.settle(id.clone()),
                Icon { glyph: Glyph::Check }
                "Settle"
            }
        }
    }
}

/// Puts an item in Waiting without a reminder, in one click. `suggested`
/// lights it when the user's question has no reply yet.
#[component]
pub(super) fn WaitButton(id: ThreadId, labelled: bool, suggested: bool) -> Element {
    let app = use_context::<AppState>();
    let tip = if suggested {
        "Waiting: your question has no reply yet"
    } else {
        "Waiting on someone else"
    };
    rsx! {
        button {
            r#type: "button",
            class: if labelled { "btn-icon btn-label" } else { "btn-icon" },
            class: if suggested { "text-blue" },
            "data-tip": app.shortcuts.tip(tip, Command::Wait),
            aria_label: (!labelled).then_some(tip),
            onclick: move |_| app.wait(id.clone(), None),
            Icon { glyph: Glyph::Hourglass }
            if labelled {
                "Waiting"
            }
        }
    }
}

/// Takes up an item's asks, moving a linked ticket that is still to do in
/// Jira first. `kind` names what that does; the label also says while it
/// runs and after it failed.
#[component]
pub fn StartButton(id: ThreadId, kind: StartKind, #[props(default)] primary: bool) -> Element {
    let state = use_context::<AppState>();
    let status_for = id.clone();
    let status = use_memo(move || state.starting.read().get(&status_for).cloned())();
    let (label, pending) = match status {
        Some(Starting::Pending) => (kind.pending_label(), true),
        Some(Starting::Failed(_)) => (kind.retry_label(), false),
        None => (kind.label(), false),
    };
    rsx! {
        button {
            r#type: "button",
            class: if primary { "btn btn-primary btn-small" } else { "btn-icon btn-label" },
            "data-tip": kind.tip(),
            disabled: pending,
            onclick: move |_| state.start(id.clone()),
            Icon { glyph: Glyph::ArrowUp }
            "{label}"
        }
    }
}

/// Why the last Start of an item failed, until it is tried again.
#[component]
pub fn StartFailure(id: ThreadId, kind: StartKind) -> Element {
    let state = use_context::<AppState>();
    let failure = use_memo(move || match state.starting.read().get(&id) {
        Some(Starting::Failed(message)) => Some(message.clone()),
        _ => None,
    })();
    let Some(message) = failure else {
        return rsx! {};
    };
    rsx! {
        p { class: "pt-2 text-xs text-pr-closed", role: "alert", "{kind.failure()}: {message}" }
    }
}

/// Pins the item to the navigator, or unpins it.
#[component]
pub fn PinButton(id: ThreadId) -> Element {
    let state = use_context::<AppState>();
    let pinned_id = id.clone();
    let pinned = use_memo(move || {
        state
            .pins
            .read()
            .as_ref()
            .is_some_and(|pins| pins.contains(&pinned_id))
    })();
    let label = if pinned { "Unpin" } else { "Pin" };
    rsx! {
        button {
            r#type: "button",
            class: "btn-icon btn-label",
            aria_pressed: pinned,
            onclick: move |_| state.toggle_pin(&id),
            Icon { glyph: Glyph::Pin }
            "{label}"
        }
    }
}

/// Snooze, Waiting, and Settle for an unmarked item; Remind, then Resume for
/// a wait set by hand or Snooze, and Settle for a waiting one; Reopen for a
/// snoozed or settled one.
#[component]
pub(super) fn MarkButtons(
    #[props(default)] compact: bool,
    id: ThreadId,
    state: ThreadState,
    waiting: Option<Waiting>,
    asked: bool,
) -> Element {
    let app = use_context::<AppState>();
    if state == ThreadState::Waiting {
        let reminder = waiting.and_then(|waiting| waiting.remind_at);
        let resume_id = id.clone();
        return rsx! {
            if !compact || waiting.is_some() {
                SnoozeMenu {
                    id: id.clone(),
                    menu_id: format!("remind-detail-{id}"),
                    labelled: true,
                    kind: MenuKind::Remind,
                    reminder,
                }
            }
            if waiting.is_some() {
                button {
                    r#type: "button",
                    class: "btn-icon btn-label",
                    onclick: move |_| app.reopen(resume_id.clone()),
                    Icon { glyph: Glyph::Undo }
                    "Resume"
                }
            } else {
                SnoozeMenu {
                    id: id.clone(),
                    menu_id: format!("snooze-detail-{id}"),
                    labelled: true,
                }
            }
            button {
                r#type: "button",
                class: "btn-icon btn-label",
                "data-tip": app.shortcuts.tip("Settle", Command::Settle),
                onclick: move |_| app.settle(id.clone()),
                Icon { glyph: Glyph::Check }
                "Settle"
            }
        };
    }
    if is_marked(state) {
        return rsx! {
            button {
                r#type: "button",
                class: "btn-icon btn-label",
                onclick: move |_| app.reopen(id.clone()),
                Icon { glyph: Glyph::Undo }
                "Reopen"
            }
        };
    }
    rsx! {
        SnoozeMenu {
            id: id.clone(),
            menu_id: format!("snooze-detail-{id}"),
            labelled: true,
        }
        if !compact {
            WaitButton { id: id.clone(), labelled: true, suggested: asked }
        }
        button {
            r#type: "button",
            class: "btn-icon btn-label",
            "data-tip": app.shortcuts.tip("Settle", Command::Settle),
            onclick: move |_| app.settle(id.clone()),
            Icon { glyph: Glyph::Check }
            "Settle"
        }
    }
}
