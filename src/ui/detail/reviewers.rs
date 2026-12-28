//! The one-click fixes of a context, with the reviewers of the user's own
//! pull requests chosen on the button that asks them.

use crate::{
    domain::{Action, Context, PrState, PullRequest, ReviewState, ReviewerChange},
    ui::{
        AppState,
        detail::header::{ActionButton, ActionButtons},
        icons::{Glyph, Icon},
        snooze::step_focus,
        state::People,
        view::{ReviewerChoice, ReviewerRow},
    },
};
use dioxus::prelude::*;

/// The fixes `actions` offered for `context`, and on the user's own pull
/// request whom to ask for a review
#[component]
pub fn ContextActions(context: Context, actions: Vec<Action>) -> Element {
    match context {
        Context::PullRequest(pr) if takes_reviewers(&pr, &actions) => rsx! {
            ReviewerActions { pr, actions }
        },
        _ => rsx! {
            ActionButtons { actions }
        },
    }
}

/// A draft asks as it is marked ready, so it needs that action to ask with.
fn takes_reviewers(pr: &PullRequest, actions: &[Action]) -> bool {
    let marks_ready = || {
        actions
            .iter()
            .any(|action| matches!(action, Action::MarkReady { .. }))
    };
    match pr.state {
        PrState::Draft => marks_ready(),
        PrState::Open => true,
        PrState::Merged | PrState::Closed => false,
    }
}

#[component]
fn ReviewerActions(pr: PullRequest, actions: Vec<Action>) -> Element {
    let state = use_context::<AppState>();
    let repo = pr.repo.clone();
    use_effect(use_reactive!(|repo| state.reviewers.ensure(repo)));
    let Some(choice) = state.reviewers.choice(&pr) else {
        return rsx! {
            ActionButtons { actions }
        };
    };
    if pr.state == PrState::Open {
        let change = choice.change();
        let primary = actions.is_empty();
        return rsx! {
            for (index, action) in actions.into_iter().enumerate() {
                FixButton {
                    pr: pr.clone(),
                    choice: choice.clone(),
                    action,
                    primary: index == 0,
                }
            }
            OpenReviewers {
                pr,
                choice,
                change,
                primary,
            }
        };
    }
    let loading = state.reviewers.awaits_usual(&pr);
    rsx! {
        for (index, action) in actions.into_iter().enumerate() {
            if index == 0 {
                ReviewerMenu { pr: pr.clone(), choice: choice.clone(), primary: true,
                    FixButton {
                        pr: pr.clone(),
                        choice: choice.clone(),
                        action,
                        primary: true,
                    }
                }
            } else if !loading {
                FixButton {
                    pr: pr.clone(),
                    choice: choice.clone(),
                    action,
                    primary: false,
                }
            }
        }
    }
}

/// A fix offered on `pr`. One that marks pull requests ready asks the people
/// picked on `pr`, so it waits until they are known.
#[component]
fn FixButton(pr: PullRequest, choice: ReviewerChoice, action: Action, primary: bool) -> Element {
    let state = use_context::<AppState>();
    let action = choice.with_reviewers(action);
    let Action::MarkReady { reviewers, .. } = &action else {
        return rsx! {
            ActionButton { action, primary }
        };
    };
    if state.reviewers.awaits_usual(&pr) {
        return rsx! {
            button {
                r#type: "button",
                class: "btn btn-small",
                class: if primary { "btn-primary" },
                disabled: true,
                "Finding reviewers…"
            }
        };
    }
    let tip = choice.describe(reviewers);
    rsx! {
        ActionButton {
            action,
            primary,
            tip,
            from: (pr.repo, pr.number),
        }
    }
}

/// How the reviews of an open pull request stand, with the list to change who
/// is asked. While nobody was asked, one click asks those picked.
#[component]
fn OpenReviewers(
    pr: PullRequest,
    choice: ReviewerChoice,
    change: ReviewerChange,
    primary: bool,
) -> Element {
    let action = (!change.is_empty()).then(|| Action::ChangeReviewers {
        repo: pr.repo.clone(),
        number: pr.number,
        change: change.clone(),
    });
    let tip = choice.describe(&change);
    let from = (pr.repo.clone(), pr.number);
    let nobody_yet = pr.reviewers.is_empty();
    // One menu for every button, as another one would close the open list
    let (joined, apart) = if nobody_yet {
        (action, None)
    } else {
        (None, action)
    };
    let label = joined.is_none().then(|| choice.summary());
    let asks = format!("Ask {} to review", change.ask.len());
    rsx! {
        ReviewerMenu {
            pr,
            primary: primary && joined.is_some(),
            label,
            choice,
            if let Some(action) = joined {
                ActionButton {
                    action,
                    primary,
                    tip: tip.clone(),
                    label: asks,
                    from: from.clone(),
                }
            }
        }
        if let Some(action) = apart {
            ActionButton {
                action,
                primary,
                tip: tip.clone(),
                from,
            }
            span { class: "text-xs text-muted", "{tip}" }
        }
    }
}

/// The list of reviewers, opened from a caret joined to the button in
/// `children`, or from a button of its own that reads `label`
#[component]
fn ReviewerMenu(
    pr: PullRequest,
    choice: ReviewerChoice,
    primary: bool,
    #[props(default)] label: Option<String>,
    children: Element,
) -> Element {
    let state = use_context::<AppState>();
    let menu = format!("reviewers-{}-{}", pr.repo, pr.number);
    let open_for = menu.clone();
    let open = use_memo(use_reactive!(|open_for| {
        state.snooze_menu.read().as_deref() == Some(open_for.as_str())
    }))();
    let toggle_for = menu.clone();
    let repo = pr.repo.clone();
    let toggle = move |_| {
        if !open {
            state.reviewers.load(repo.clone());
        }
        state.toggle_snooze_menu(toggle_for.clone());
    };
    let joined = label.is_none();
    rsx! {
        span { class: "snooze-anchor done-anchor",
            span {
                class: if joined { "btn-split" } else { "inline-flex" },
                "data-open": open.then_some(""),
                {children}
                button {
                    r#type: "button",
                    id: "{menu}-trigger",
                    class: "btn btn-small",
                    class: if primary { "btn-primary" },
                    aria_label: joined.then_some("Choose reviewers"),
                    "data-tip": joined.then_some("Choose reviewers"),
                    aria_haspopup: "dialog",
                    aria_expanded: open,
                    onclick: toggle,
                    if let Some(label) = label {
                        "{label}"
                    }
                    span { class: "inline-flex rotate-90",
                        Icon { glyph: Glyph::ChevronRight }
                    }
                }
            }
            if open {
                ReviewerList { menu: menu.clone(), pr, choice }
            }
        }
    }
}

/// The open list under its filter, which has the focus first. Arrow keys move
/// between the filter and the people; Escape closes the list.
#[component]
fn ReviewerList(menu: String, pr: PullRequest, choice: ReviewerChoice) -> Element {
    let state = use_context::<AppState>();
    let mut filter = use_signal(String::new);
    // A list that leaves while open, as after a live update, must not come
    // back open.
    let open_menu = menu.clone();
    use_drop(move || {
        if state.snooze_menu.peek().as_deref() == Some(open_menu.as_str()) {
            state.close_snooze_menu();
        }
    });
    let trigger = format!("{menu}-trigger");
    let wanted = filter.read().trim().to_lowercase();
    let shown = choice
        .rows
        .iter()
        .filter(|row| {
            [&row.person.name, &row.person.id]
                .into_iter()
                .any(|name| name.to_lowercase().contains(&wanted))
        })
        .cloned()
        .collect::<Vec<_>>();
    // The filter is the first of the rows the arrow keys move through
    let rows = shown.len().saturating_add(1);
    let problem = match state.reviewers.people(&pr.repo) {
        People::Loading => Some("Loading people…".to_owned()),
        People::Failed(error) => Some(format!("Could not load people: {error}")),
        People::Loaded(_) if shown.is_empty() => Some("Nobody by that name.".to_owned()),
        People::Loaded(_) => None,
    };
    rsx! {
        div {
            class: "snooze-backdrop",
            "aria-hidden": "true",
            onclick: move |_| state.close_snooze_menu(),
        }
        div {
            id: "{menu}",
            role: "dialog",
            aria_label: "Reviewers",
            class: "snooze-menu",
            input {
                id: "{menu}-0",
                class: "reviewer-filter",
                r#type: "text",
                autocomplete: "off",
                placeholder: "Find someone",
                aria_label: "Find a reviewer",
                value: "{filter}",
                oninput: move |event| filter.set(event.value()),
                onkeydown: move |event: KeyboardEvent| {
                    // Home and End stay with the text
                    if !matches!(event.key(), Key::Home | Key::End) {
                        step_focus(&state, &event, 0, rows, &menu, &trigger);
                    }
                },
            }
            div { class: "reviewer-list",
                for (index, row) in (1_usize..).zip(shown) {
                    PersonRow {
                        key: "{row.person.id}",
                        id: "{menu}-{index}",
                        row: row.clone(),
                        onpick: {
                            let (pr, login, on) = (pr.clone(), row.person.id.clone(), !row.picked);
                            move |()| state.reviewers.pick(&pr, login.clone(), on)
                        },
                        onkeydown: {
                            let (menu, trigger) = (menu.clone(), trigger.clone());
                            move |event: KeyboardEvent| {
                                step_focus(&state, &event, index, rows, &menu, &trigger);
                            }
                        },
                    }
                }
            }
            if let Some(problem) = problem {
                p { class: "px-2 py-1 text-xs text-muted", "{problem}" }
            }
        }
    }
}

#[component]
fn PersonRow(
    id: String,
    row: ReviewerRow,
    onpick: EventHandler<()>,
    onkeydown: EventHandler<KeyboardEvent>,
) -> Element {
    let tone = match row.state {
        Some(ReviewState::Approved) => "text-ok",
        Some(ReviewState::ChangesRequested) => "text-pr-closed",
        _ => "",
    };
    rsx! {
        button {
            r#type: "button",
            role: "checkbox",
            id: "{id}",
            class: "snooze-item reviewer-row",
            tabindex: "-1",
            aria_checked: if row.picked { "true" } else { "false" },
            "data-tip": (row.person.name != row.person.id).then(|| row.person.id.clone()),
            onclick: move |_| onpick.call(()),
            onkeydown: move |event| onkeydown.call(event),
            span { class: "reviewer-tick",
                if row.picked {
                    Icon { glyph: Glyph::Check }
                }
            }
            span { class: "truncate", "{row.person.name}" }
            span { class: "snooze-when {tone}", {row.note()} }
        }
    }
}
