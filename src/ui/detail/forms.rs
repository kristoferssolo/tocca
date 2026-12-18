//! Inline forms inside a work item: linking two Jira tickets, moving a context
//! between work items, and adding a Jira ticket to a work item.

use crate::{
    api,
    domain::{Thread, ThreadId, TicketKey},
    ui::{
        AppState, error_message,
        view::{self, LinkForm, MoveTarget, RelationChoice, TicketForm},
    },
};
use dioxus::prelude::*;
use std::sync::Arc;

/// Relates the ticket to another one in Jira, then closes; Jira's refresh
/// shows the new relation. Enter adds and Escape closes. A failure stays in
/// the form with the typed key.
#[component]
pub(super) fn AddLinkForm(ticket: TicketKey, linking: Signal<bool>) -> Element {
    let state = use_context::<AppState>();
    let types = use_resource(api::jira_link_types);
    let mut form = use_signal(LinkForm::default);
    let (choices, load_error) = match &*types.read() {
        Some(Ok(types)) => (view::relation_choices(types), None),
        Some(Err(error)) => (
            view::relation_choices(&[]),
            Some(format!(
                "Could not load link types: {}",
                error_message(error)
            )),
        ),
        None => (view::relation_choices(&[]), None),
    };
    let loading = types.read().is_none();
    let submit = use_callback({
        let ticket = ticket.clone();
        let choices = choices.clone();
        move |()| {
            let Some((relation, other)) = form.write().submit(&ticket, &choices) else {
                return;
            };
            let ticket = ticket.clone();
            spawn(async move {
                match api::add_relation(ticket, relation, other).await {
                    Ok(inbox) => {
                        state.finish(Ok(inbox));
                        linking.set(false);
                    }
                    Err(error) => form.write().fail(error_message(&error)),
                }
            });
        }
    });
    let mut close = move || {
        if !form.peek().sending() {
            linking.set(false);
        }
    };
    rsx! {
        LinkFields {
            id: format!("link-{ticket}"),
            choices,
            form: form(),
            loading,
            load_error,
            onchoose: move |value| form.write().choice = Some(value),
            oninput: move |input| form.write().edit(input),
            onsubmit: move |()| submit.call(()),
            oncancel: move |()| close(),
        }
    }
}

/// The add-link form's fields for one state of [`LinkForm`].
#[component]
fn LinkFields(
    id: String,
    choices: Vec<RelationChoice>,
    form: LinkForm,
    loading: bool,
    load_error: Option<String>,
    onchoose: EventHandler<String>,
    oninput: EventHandler<String>,
    onsubmit: EventHandler<()>,
    oncancel: EventHandler<()>,
) -> Element {
    let sending = form.sending();
    let chosen = form.chosen(&choices).map(|choice| choice.value.clone());
    let problem = form.problem().map(ToOwned::to_owned);
    let problem_id = format!("{id}-problem");
    let invalid = problem.is_some().then_some("true");
    let described_by = problem.is_some().then(|| problem_id.clone());
    rsx! {
        div { class: "link-form",
            select {
                class: "link-select",
                aria_label: "Relation",
                disabled: sending,
                onchange: move |event| onchoose.call(event.value()),
                for choice in choices {
                    option {
                        value: "{choice.value}",
                        selected: chosen.as_deref() == Some(choice.value.as_str()),
                        "{choice.label}"
                    }
                }
            }
            input {
                class: "link-key",
                r#type: "text",
                aria_label: "Ticket key",
                aria_invalid: invalid,
                aria_describedby: described_by,
                placeholder: "OPS-123",
                spellcheck: "false",
                autocomplete: "off",
                autofocus: true,
                disabled: sending,
                value: "{form.input}",
                oninput: move |event| oninput.call(event.value()),
                onkeydown: move |event| match event.key() {
                    Key::Enter => onsubmit.call(()),
                    Key::Escape => oncancel.call(()),
                    _ => {}
                },
            }
            button {
                r#type: "button",
                class: "btn btn-primary btn-small",
                disabled: sending,
                onclick: move |_| onsubmit.call(()),
                if sending {
                    "Adding…"
                } else {
                    "Add"
                }
            }
            button {
                r#type: "button",
                class: "btn-text text-xs",
                disabled: sending,
                onclick: move |_| oncancel.call(()),
                "Cancel"
            }
            if loading {
                span { class: "text-muted", "Loading link types…" }
            }
        }
        if let Some(problem) = problem {
            p { id: problem_id, class: "link-problem", role: "alert", "{problem}" }
        } else if let Some(load_error) = load_error {
            p { class: "link-problem", role: "alert", "{load_error}" }
        }
    }
}

/// Picks the work item a context moves to: its own, or another open one
/// found by typing part of its title, project, or ticket key. Enter takes
/// the first match and Escape closes.
#[component]
pub(super) fn MoveForm(from: ThreadId, context_key: String, moving: Signal<bool>) -> Element {
    let state = use_context::<AppState>();
    let mut query = use_signal(String::new);
    let targets = view::move_targets(&state.threads.read(), &from, &query.read());
    rsx! {
        MoveFields {
            query: query(),
            own: from.as_str() != context_key,
            targets,
            onquery: move |text| query.set(text),
            onchoose: move |target| {
                state.move_context(context_key.clone(), target);
                moving.set(false);
            },
            oncancel: move |()| moving.set(false),
        }
    }
}

/// The move form's filter and the work items it finds. Choosing `None`
/// picks the context's own item.
#[component]
fn MoveFields(
    query: String,
    own: bool,
    targets: Vec<MoveTarget>,
    onquery: EventHandler<String>,
    onchoose: EventHandler<Option<ThreadId>>,
    oncancel: EventHandler<()>,
) -> Element {
    let first = targets.first().map(|target| target.id.clone());
    let nothing_found = targets.is_empty() && !query.trim().is_empty();
    rsx! {
        div { class: "link-form",
            input {
                class: "move-filter",
                r#type: "text",
                aria_label: "Find a work item",
                placeholder: "Find a work item",
                spellcheck: "false",
                autocomplete: "off",
                autofocus: true,
                value: "{query}",
                oninput: move |event| onquery.call(event.value()),
                onkeydown: move |event| match event.key() {
                    Key::Enter => {
                        if let Some(first) = first.clone() {
                            onchoose.call(Some(first));
                        }
                    }
                    Key::Escape => oncancel.call(()),
                    _ => {}
                },
            }
            button {
                r#type: "button",
                class: "btn-text text-xs",
                onclick: move |_| oncancel.call(()),
                "Cancel"
            }
        }
        ul { class: "move-targets",
            if own {
                li {
                    button {
                        r#type: "button",
                        class: "move-target",
                        onclick: move |_| onchoose.call(None),
                        "Own item"
                    }
                }
            }
            for target in targets {
                li { key: "{target.id}",
                    button {
                        r#type: "button",
                        class: "move-target",
                        onclick: {
                            let id = target.id;
                            move |_| onchoose.call(Some(id.clone()))
                        },
                        span { class: "min-w-0 truncate", "{target.title}" }
                        if let Some(project) = &target.project {
                            span { class: "text-muted", "{project}" }
                        }
                    }
                }
            }
            if nothing_found {
                li { class: "text-muted", "No open work item matches" }
            }
        }
    }
}

/// Adds a Jira ticket to the work item by its key, whoever it is assigned
/// to, then closes. "Also link in Jira" shows when the item has a ticket and
/// the site has a Relates link type. A failure stays in the form with the
/// typed key.
#[component]
pub fn AddTicketForm(thread: Arc<Thread>, adding: Signal<bool>) -> Element {
    let state = use_context::<AppState>();
    let has_ticket = thread.ticket_key().is_some();
    let types = use_resource(move || async move {
        if !has_ticket {
            return Ok(Vec::new());
        }
        api::jira_link_types().await
    });
    let mut form = use_signal(TicketForm::default);
    let can_link = matches!(&*types.read(), Some(Ok(types)) if view::can_link_added(types));
    let id = thread.id.clone();
    let submit = use_callback(move |()| {
        let Some(key) = form.write().submit() else {
            return;
        };
        let link = can_link && form.peek().link;
        let id = id.clone();
        spawn(async move {
            match api::add_ticket(id, key.to_string(), link).await {
                Ok(inbox) => {
                    state.finish(Ok(inbox));
                    adding.set(false);
                }
                Err(error) => form.write().fail(error_message(&error)),
            }
        });
    });
    rsx! {
        TicketFields {
            id: format!("add-ticket-{}", thread.id),
            form: form(),
            can_link,
            oninput: move |input| form.write().edit(input),
            onlink: move |link| form.write().link = link,
            onsubmit: move |()| submit.call(()),
            oncancel: move |()| {
                if !form.peek().sending() {
                    adding.set(false);
                }
            },
        }
    }
}

/// The add-ticket form's fields for one state of [`TicketForm`].
#[component]
fn TicketFields(
    id: String,
    form: TicketForm,
    can_link: bool,
    oninput: EventHandler<String>,
    onlink: EventHandler<bool>,
    onsubmit: EventHandler<()>,
    oncancel: EventHandler<()>,
) -> Element {
    let sending = form.sending();
    let problem = form.problem().map(ToOwned::to_owned);
    let problem_id = format!("{id}-problem");
    let invalid = problem.is_some().then_some("true");
    let described_by = problem.is_some().then(|| problem_id.clone());
    rsx! {
        div { class: "link-form",
            input {
                class: "link-key",
                r#type: "text",
                aria_label: "Ticket key",
                aria_invalid: invalid,
                aria_describedby: described_by,
                placeholder: "OPS-123",
                spellcheck: "false",
                autocomplete: "off",
                autofocus: true,
                disabled: sending,
                value: "{form.input}",
                oninput: move |event| oninput.call(event.value()),
                onkeydown: move |event| match event.key() {
                    Key::Enter => onsubmit.call(()),
                    Key::Escape => oncancel.call(()),
                    _ => {}
                },
            }
            if can_link {
                label { class: "flex items-center gap-1.5 text-muted",
                    input {
                        r#type: "checkbox",
                        checked: form.link,
                        disabled: sending,
                        onchange: move |event| onlink.call(event.checked()),
                    }
                    "Also link in Jira"
                }
            }
            button {
                r#type: "button",
                class: "btn btn-primary btn-small",
                disabled: sending,
                onclick: move |_| onsubmit.call(()),
                if sending {
                    "Adding…"
                } else {
                    "Add ticket"
                }
            }
            button {
                r#type: "button",
                class: "btn-text text-xs",
                disabled: sending,
                onclick: move |_| oncancel.call(()),
                "Cancel"
            }
        }
        if let Some(problem) = problem {
            p { id: problem_id, class: "link-problem", role: "alert", "{problem}" }
        }
    }
}
