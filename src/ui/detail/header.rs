//! Context header, review summary, status controls, placement buttons, and
//! quick actions inside an expanded work item.

use crate::{
    domain::{
        Action, Checks, Context, ContextStatus, Placed, PrRole, PrState, PullRequest,
        ReviewDecision, ThreadContext, Turn,
    },
    ui::{
        AppState,
        detail::reviewers::ContextActions,
        icons::{Glyph, Icon},
        state::PrKey,
        time,
        view::{self, ContextIcon},
    },
};
use dioxus::prelude::*;
use jiff::Timestamp;

/// Keep the PR number visible even when the repository name has to truncate.
pub fn review_source(pr: &PullRequest) -> Element {
    let repo = view::repo_name(&pr.repo);
    rsx! {
        a {
            class: "review-source",
            href: pr.url.clone(),
            aria_label: "{repo} #{pr.number}",
            Icon { glyph: Glyph::PullRequest }
            span { class: "truncate", "{repo}" }
            "#{pr.number}"
            Icon { glyph: Glyph::ArrowUpRight }
        }
    }
}

/// Facts about the selected review, with the working controls one click away.
pub(super) fn review_summary(
    pr: &PullRequest,
    source_in_header: bool,
    show_title: bool,
    manual: Option<ContextStatus>,
    mut managing: Signal<bool>,
) -> Element {
    let age = time::age(pr.updated_at, Timestamp::now());
    let age = if age == "0m" {
        "Just now".to_owned()
    } else {
        format!("{age} ago")
    };
    let decision = match (pr.role, pr.review) {
        (PrRole::Reviewer { requested: true }, _) => "Review requested",
        (_, ReviewDecision::Approved) => "Approved",
        (_, ReviewDecision::ChangesRequested) => "Changes requested",
        (_, ReviewDecision::Pending) => "Review pending",
    };
    rsx! {
        if show_title {
            h2 { class: "review-heading", {view::review_title(pr)} }
        }
        div { class: "review-meta",
            if !source_in_header {
                {review_source(pr)}
            }
            if let Some(key) = &pr.ticket {
                span { class: "font-mono", "{key}" }
            }
            span { "{pr.author.name}" }
            span { "{age}" }
            if pr.state == PrState::Draft {
                span { "Draft" }
            }
            match pr.checks {
                Checks::Passing => rsx! {
                    span { class: "inline-flex items-center gap-1",
                        span { class: "text-ok",
                            Icon { glyph: Glyph::Check }
                        }
                        "Checks passed"
                    }
                },
                Checks::Pending => rsx! {
                    span { "Checks running" }
                },
                Checks::Failing => rsx! {
                    span { class: "text-pr-closed", "Checks failing" }
                },
                Checks::None => rsx! {},
            }
            button {
                r#type: "button",
                class: "review-decision",
                class: if matches!(pr.role, PrRole::Reviewer { requested: true }) { "text-blue" },
                aria_expanded: managing(),
                "data-tip": "Review actions",
                onclick: move |_| managing.toggle(),
                "{decision}"
                span { class: "sr-only", ", review actions" }
                span { class: "chevron inline-flex",
                    Icon { glyph: Glyph::ChevronRight }
                }
            }
            if let Some(status) = manual {
                span { "{view::status_label(status)}" }
            }
        }
    }
}

/// Where a context lives, linked to it, then its status, which the user can
/// set by hand, and its one-click fixes.
#[component]
pub(super) fn ContextHeader(
    review_actions: Option<Element>,
    entry: ThreadContext,
    /// The one-click fixes, unless the caller shows them
    actions: Option<Vec<Action>>,
    show_icon: bool,
    show_done: bool,
    /// Opens the add-link form, for a ticket
    mut linking: Signal<bool>,
    /// Opens the move form
    moving: Signal<bool>,
) -> Element {
    let ThreadContext {
        context,
        manual,
        turn,
        placed,
        ..
    } = entry;
    let context_key = context.key();
    let done = turn == Turn::Done;
    let icon = ContextIcon::for_context(&context);
    let place = view::place(&context);
    let links = matches!(&context, Context::Ticket(ticket) if ticket.unavailable.is_none());
    let review = review_actions.is_some();
    rsx! {
        div {
            class: "flex min-h-[28px] flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted",
            class: if review { "review-management" } else { "pt-3" },
            if !review {
                if show_icon {
                    span { class: icon.app_class(),
                        Icon { glyph: icon.into() }
                    }
                }
                if let Some(url) = view::context_url(&context) {
                    a {
                        class: "min-w-0 max-w-[calc(100%-22px)] truncate hover:text-text hover:underline",
                        href: "{url}",
                        "{place}"
                    }
                } else {
                    span { class: "min-w-0 truncate", "{place}" }
                }
            }
            StatusControl {
                context_key: context_key.clone(),
                status: view::status(&context).into_owned(),
                manual,
                done,
            }
            if show_done {
                QuickDoneButton {
                    context_key: context_key.clone(),
                    quick: view::QuickDone::new(manual, done),
                }
            }
            if let Some(actions) = actions {
                ContextActions { context, actions }
            }
            if links {
                button {
                    r#type: "button",
                    class: "btn-text text-xs",
                    aria_expanded: if linking() { "true" } else { "false" },
                    onclick: move |_| linking.toggle(),
                    "Add link…"
                }
            }
            PlacementButtons { context_key, placed, moving }
            if let Some(actions) = review_actions {
                {actions}
            }
        }
    }
}

/// One-click fixes, the first of which leads.
#[component]
pub(super) fn ActionButtons(actions: Vec<Action>) -> Element {
    rsx! {
        for (index, action) in actions.into_iter().enumerate() {
            ActionButton { action, primary: index == 0 }
        }
    }
}

/// Applies a one-click fix.
#[component]
pub(super) fn ActionButton(
    action: ReadSignal<Action>,
    primary: bool,
    /// What the button does beyond its label
    #[props(default)]
    tip: String,
    /// Replaces the action's own label
    #[props(default)]
    label: Option<String>,
    /// The pull request whose picked reviewers the action carries
    #[props(default)]
    from: Option<PrKey>,
) -> Element {
    let state = use_context::<AppState>();
    let pending = use_memo(move || state.pending_action.read().as_ref() == Some(&*action.read()))();
    let label = label.unwrap_or_else(|| view::action_label(&action.read()));
    rsx! {
        button {
            r#type: "button",
            class: "btn btn-small",
            class: if primary { "btn-primary" },
            "data-tip": (!tip.is_empty()).then_some(tip),
            disabled: pending,
            onclick: move |_| state.perform(action.read().clone(), from.clone()),
            if pending {
                "{label}…"
            } else {
                "{label}"
            }
        }
    }
}

/// Move… for any context, and Remove for a ticket the user added or Back
/// to automatic for a context they moved
#[component]
pub(super) fn PlacementButtons(
    context_key: String,
    placed: Option<Placed>,
    moving: Signal<bool>,
) -> Element {
    let state = use_context::<AppState>();
    let mut moving = moving;
    let (undo, tip) = match placed {
        Some(Placed::Added) => (Some("Remove"), "Take this ticket out of the work item"),
        Some(Placed::Moved) => (Some("Back to automatic"), "Group it the way tocca would"),
        None => (None, ""),
    };
    rsx! {
        button {
            r#type: "button",
            class: "btn-text text-xs",
            aria_expanded: if moving() { "true" } else { "false" },
            onclick: move |_| moving.toggle(),
            "Move…"
        }
        if let Some(undo) = undo {
            button {
                r#type: "button",
                class: "btn-text text-xs",
                "data-tip": tip,
                onclick: move |_| state.clear_placement(context_key.clone()),
                "{undo}"
            }
        }
    }
}

const STATUS_CHOICES: [ContextStatus; 3] = [
    ContextStatus::NeedsReply,
    ContextStatus::Waiting,
    ContextStatus::Done,
];

const fn status_value(status: ContextStatus) -> &'static str {
    match status {
        ContextStatus::NeedsReply => "needs_reply",
        ContextStatus::Waiting => "waiting",
        ContextStatus::Done => "done",
    }
}

/// Whose move a context is: what tocca derives, labelled Auto, or what the
/// user set. Choosing Auto hands a set status back.
#[component]
fn StatusControl(
    context_key: String,
    status: String,
    manual: Option<ContextStatus>,
    done: bool,
) -> Element {
    let state = use_context::<AppState>();
    let pending_for = context_key.clone();
    let pending =
        use_memo(move || state.pending_status.read().as_deref() == Some(pending_for.as_str()))();
    let tone = match manual {
        Some(ContextStatus::NeedsReply) => "text-blue",
        Some(ContextStatus::Waiting) => "text-slack",
        Some(ContextStatus::Done) => "text-ok",
        None if done => "text-ok",
        None => "text-muted",
    };
    rsx! {
        label { class: "status-control ml-auto {tone}",
            span { class: "sr-only", "Status" }
            select {
                class: "status-select",
                disabled: pending,
                onchange: move |event| {
                    let chosen = STATUS_CHOICES
                        .into_iter()
                        .find(|status| status_value(*status) == event.value());
                    if chosen != manual {
                        state.set_status(context_key.clone(), chosen);
                    }
                },
                option { value: "", selected: manual.is_none(), "Auto: {status}" }
                for choice in STATUS_CHOICES {
                    option {
                        value: status_value(choice),
                        selected: manual == Some(choice),
                        {view::status_label(choice)}
                    }
                }
            }
            span { class: "status-chevron", "aria-hidden": "true",
                Icon { glyph: Glyph::ChevronRight }
            }
        }
    }
}

/// One click to mark a context Done, or to hand a Done the user set back to
/// tocca. A side tab's button stays out of the tab order and does not take
/// focus on a click, so focus stays on the tab; the open tab's header has the
/// focusable one.
#[component]
pub fn QuickDoneButton(
    context_key: String,
    quick: view::QuickDone,
    /// Extra classes, such as the side tab's placement
    #[props(default)]
    class: String,
    #[props(default = true)] focusable: bool,
) -> Element {
    let state = use_context::<AppState>();
    let pending_for = context_key.clone();
    let pending =
        use_memo(move || state.pending_status.read().as_deref() == Some(pending_for.as_str()))();
    let label = quick.label();
    rsx! {
        button {
            r#type: "button",
            class: "btn-icon quick-done {class}",
            "data-active": quick.active().then_some("true"),
            "data-tip": label,
            aria_label: label,
            aria_disabled: (!quick.clickable()).then_some("true"),
            tabindex: (!focusable).then_some("-1"),
            disabled: pending,
            onmousedown: move |event| {
                if !focusable {
                    event.prevent_default();
                }
            },
            onclick: move |_| {
                if quick.clickable() {
                    state.set_status(context_key.clone(), quick.sets());
                }
            },
            Icon { glyph: Glyph::Check }
        }
    }
}
