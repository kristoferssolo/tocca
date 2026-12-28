//! Inline forms inside a work item: linking two Jira tickets, moving a context
//! between work items, and adding a Jira ticket to a work item.

use crate::{
    api,
    domain::{Thread, ThreadId, TicketKey},
    ui::{
        AppState, error_message,
        view::{self, KeyForm},
    },
};
use dioxus::prelude::*;
use std::sync::Arc;

/// Relates the ticket to another one in Jira, then closes; Jira's refresh
/// shows the new relation. Enter adds and Escape closes. A failure stays in
/// the form with the typed key.
#[component]
pub(super) fn AddLinkForm(ticket: TicketKey, mut linking: Signal<bool>) -> Element {
    let state = use_context::<AppState>();
    let types = use_resource(api::jira_link_types);
    let mut form = use_signal(KeyForm::default);
    let mut picked = use_signal(|| None::<String>);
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
    let chosen = view::chosen_relation(picked.read().as_deref(), &choices).cloned();
    let id = format!("link-{ticket}");
    let submit = use_callback({
        let choices = choices.clone();
        move |()| {
            // Read here, as the choice may have changed since the last render
            let picked = picked.peek();
            let Some(chosen) = view::chosen_relation(picked.as_deref(), &choices) else {
                return;
            };
            let relation = chosen.relation.clone();
            let Some(other) = form.write().submit(Some(&ticket)) else {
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
    rsx! {
        div { class: "link-form",
            select {
                class: "link-select",
                aria_label: "Relation",
                disabled: form.read().sending(),
                onchange: move |event| picked.set(Some(event.value())),
                for choice in choices {
                    option {
                        value: "{choice.value}",
                        selected: chosen.as_ref() == Some(&choice),
                        "{choice.label}"
                    }
                }
            }
            KeyInput {
                id: id.clone(),
                form,
                open: linking,
                onsubmit: submit,
            }
            FormButtons {
                add: "Add",
                form,
                open: linking,
                onsubmit: submit,
            }
            if types.read().is_none() {
                span { class: "text-muted", "Loading link types…" }
            }
        }
        if let Some(problem) = form.read().problem() {
            p { id: "{id}-problem", class: "link-problem", role: "alert", "{problem}" }
        } else if let Some(load_error) = load_error {
            p { class: "link-problem", role: "alert", "{load_error}" }
        }
    }
}

/// The ticket key of `form`. Enter submits it, and Escape closes the form
/// unless it is sending. The problem has the id `{id}-problem`.
#[component]
fn KeyInput(
    id: String,
    mut form: Signal<KeyForm>,
    mut open: Signal<bool>,
    onsubmit: EventHandler<()>,
) -> Element {
    let failed = form.read().problem().is_some();
    rsx! {
        input {
            class: "link-key",
            r#type: "text",
            aria_label: "Ticket key",
            aria_invalid: failed.then_some("true"),
            aria_describedby: failed.then(|| format!("{id}-problem")),
            placeholder: "OPS-123",
            spellcheck: "false",
            autocomplete: "off",
            autofocus: true,
            disabled: form.read().sending(),
            value: "{form.read().input}",
            oninput: move |event| form.write().edit(event.value()),
            onkeydown: move |event| match event.key() {
                Key::Enter => onsubmit.call(()),
                Key::Escape if !form.peek().sending() => open.set(false),
                _ => {}
            },
        }
    }
}

/// `add`, which submits `form`, and Cancel, which closes it
#[component]
fn FormButtons(
    add: &'static str,
    form: Signal<KeyForm>,
    mut open: Signal<bool>,
    onsubmit: EventHandler<()>,
) -> Element {
    let sending = form.read().sending();
    rsx! {
        button {
            r#type: "button",
            class: "btn btn-primary btn-small",
            disabled: sending,
            onclick: move |_| onsubmit.call(()),
            if sending {
                "Adding…"
            } else {
                "{add}"
            }
        }
        button {
            r#type: "button",
            class: "btn-text text-xs",
            disabled: sending,
            onclick: move |_| {
                if !form.peek().sending() {
                    open.set(false);
                }
            },
            "Cancel"
        }
    }
}

/// Picks the work item a context moves to: its own, or another open one
/// found by typing part of its title, project, or ticket key. Enter takes
/// the first match and Escape closes.
#[component]
pub(super) fn MoveForm(from: ThreadId, context_key: String, mut moving: Signal<bool>) -> Element {
    let state = use_context::<AppState>();
    let mut query = use_signal(String::new);
    let targets = view::move_targets(&state.threads.read(), &from, &query.read());
    let first = targets.first().map(|target| target.id.clone());
    let nothing_found = targets.is_empty() && !query.read().trim().is_empty();
    let own = from.as_str() != context_key;
    // `None` is the context's own item
    let choose = use_callback(move |target: Option<ThreadId>| {
        state.move_context(context_key.clone(), target);
        moving.set(false);
    });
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
                oninput: move |event| query.set(event.value()),
                onkeydown: move |event| match event.key() {
                    Key::Enter => {
                        if let Some(first) = first.clone() {
                            choose.call(Some(first));
                        }
                    }
                    Key::Escape => moving.set(false),
                    _ => {}
                },
            }
            button {
                r#type: "button",
                class: "btn-text text-xs",
                onclick: move |_| moving.set(false),
                "Cancel"
            }
        }
        ul { class: "move-targets",
            if own {
                li {
                    button {
                        r#type: "button",
                        class: "move-target",
                        onclick: move |_| choose.call(None),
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
                            let id = target.id.clone();
                            move |_| choose.call(Some(id.clone()))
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
pub fn AddTicketForm(thread: Arc<Thread>, mut adding: Signal<bool>) -> Element {
    let state = use_context::<AppState>();
    let has_ticket = thread.ticket_key().is_some();
    let types = use_resource(move || async move {
        if !has_ticket {
            return Ok(Vec::new());
        }
        api::jira_link_types().await
    });
    let mut form = use_signal(KeyForm::default);
    let mut link = use_signal(|| false);
    let can_link = matches!(&*types.read(), Some(Ok(types)) if view::can_link_added(types));
    let form_id = format!("add-ticket-{}", thread.id);
    let id = thread.id.clone();
    let submit = use_callback(move |()| {
        let Some(key) = form.write().submit(None) else {
            return;
        };
        let link = can_link && *link.peek();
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
        div { class: "link-form",
            KeyInput {
                id: form_id.clone(),
                form,
                open: adding,
                onsubmit: submit,
            }
            if can_link {
                label { class: "flex items-center gap-1.5 text-muted",
                    input {
                        r#type: "checkbox",
                        checked: link(),
                        disabled: form.read().sending(),
                        onchange: move |event| link.set(event.checked()),
                    }
                    "Also link in Jira"
                }
            }
            FormButtons {
                add: "Add ticket",
                form,
                open: adding,
                onsubmit: submit,
            }
        }
        if let Some(problem) = form.read().problem() {
            p {
                id: "{form_id}-problem",
                class: "link-problem",
                role: "alert",
                "{problem}"
            }
        }
    }
}
