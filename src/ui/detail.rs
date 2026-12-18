//! An expanded work item: its contexts' conversations and a note composer.

use crate::{
    api,
    domain::{
        Action, Attachment, Checks, Context, ContextStatus, Discussion, Message, Note, Placed,
        PrRole, PrState, PullRequest, ReviewDecision, SlackThread, StatusCategory, Thread,
        ThreadId, TicketKey, Turn,
    },
    mrkdwn::{self, Block, Span},
    ui::{
        AppState, error_message,
        icons::{Glyph, Icon},
        time,
        view::{self, ContextIcon, LinkForm, MoveTarget, RelationChoice, RelationRow, TicketForm},
    },
};
use dioxus::prelude::*;
use jiff::{Timestamp, tz::TimeZone};
use std::{cell::Cell, rc::Rc, sync::Arc};

/// One context of an expanded item: where it lives and its status, then its
/// conversation. `show_icon` marks the source when no tab names it. The quick
/// Done button and the one-click fix show in its header, unless `show_done`
/// or `show_fix` leaves them to the caller.
#[component]
pub fn ContextPanel(
    thread: Arc<Thread>,
    index: usize,
    context_key: String,
    show_icon: bool,
    #[props(default = true)] show_done: bool,
    #[props(default = true)] show_fix: bool,
    review_actions: Option<Element>,
    #[props(default)] source_in_header: bool,
) -> Element {
    let linking = use_signal(|| false);
    let managing = use_signal(|| false);
    let moving = use_signal(|| false);
    // Where the "New" divider goes stays put while the panel shows, after
    // the context is marked read
    let shown_unread = use_hook(|| Rc::new(Cell::new(None::<Timestamp>)));
    let Some(thread_context) = thread.contexts.get(index) else {
        return rsx! {};
    };
    if shown_unread.get().is_none() {
        shown_unread.set(thread_context.unread);
    }
    let unread_since = shown_unread.get();
    let context = &thread_context.context;
    let icon = ContextIcon::for_context(context);
    let placed = thread_context.placed;
    let move_form = moving().then(|| {
        rsx! {
            MoveForm {
                from: thread.id.clone(),
                context_key: context_key.clone(),
                moving,
            }
        }
    });
    if let Context::Note(note) = context {
        return rsx! {
            NoteRow {
                icon,
                note: note.clone(),
                show_icon,
                placed,
                context_key,
                moving,
            }
            {move_form}
        };
    }
    let action = view::context_action(context, &thread.actions)
        .filter(|_| show_fix)
        .cloned();
    let review = review_actions.is_some();
    let header = rsx! {
        if review && let Context::PullRequest(pr) = context {
            {
                review_summary(
                    pr,
                    source_in_header,
                    !show_icon && pr.title != thread.title,
                    thread_context.manual,
                    managing,
                )
            }
        }
        if !review || managing() {
            ContextHeader {
                review_actions,
                icon,
                place: view::place(context),
                url: view::context_url(context).map(ToOwned::to_owned),
                context_key: context_key.clone(),
                status: view::status(context),
                manual: thread_context.manual,
                done: thread_context.turn == Turn::Done,
                action,
                show_icon,
                show_done,
                linking: matches!(context, Context::Ticket(ticket) if ticket.unavailable.is_none())
                    .then_some(linking),
                placed,
                moving,
            }
        }
        {move_form}
    };
    match context {
        Context::Ticket(ticket) => rsx! {
            div {
                {header}
                if let Some(reason) = &ticket.unavailable {
                    p { class: "link-problem", "{reason}" }
                } else {
                    if linking() {
                        AddLinkForm { ticket: ticket.key.clone(), linking }
                    }
                    TicketRelations { rows: view::relation_rows(&ticket.relations) }
                    TicketDiscussion {
                        discussion: ticket.discussion.clone(),
                        url: ticket.url.clone(),
                        fold_key: context_key,
                        unread_since,
                    }
                }
            }
        },
        Context::PullRequest(pr) => {
            let described = !pr.description.trim().is_empty();
            rsx! {
                div {
                    {header}
                    Description {
                        text: pr.description.clone(),
                        fold_key: context_key,
                        review,
                    }
                    Messages {
                        messages: pr.unanswered.clone(),
                        ruled: described,
                        fold_key: None,
                        unread_since,
                    }
                }
            }
        }
        Context::Slack(slack) => rsx! {
            div {
                {header}
                SlackConversation { slack: slack.clone(), unread_since }
            }
        },
        Context::Note(_) => rsx! {},
    }
}

/// Relates the ticket to another one in Jira, then closes; Jira's refresh
/// shows the new relation. Enter adds and Escape closes. A failure stays in
/// the form with the typed key.
#[component]
fn AddLinkForm(ticket: TicketKey, linking: Signal<bool>) -> Element {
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

/// A ticket's parent, sub-tasks, and links, one line per kind of relation.
/// Each key opens its ticket; its summary shows on hover.
#[component]
fn TicketRelations(rows: Vec<RelationRow>) -> Element {
    if rows.is_empty() {
        return rsx! {};
    }
    rsx! {
        dl { class: "relations",
            for row in rows {
                dt { class: if row.blocking { "text-pr-closed" } else { "text-muted" }, "{row.label}" }
                dd {
                    for (index, ticket) in row.tickets.into_iter().enumerate() {
                        if index > 0 {
                            span { class: "text-muted", ", " }
                        }
                        span { class: "relation",
                            a {
                                class: "relation-key",
                                href: "{ticket.url}",
                                "data-tip": (!ticket.summary.is_empty()).then(|| ticket.summary.clone()),
                                "{ticket.key}"
                            }
                            if !ticket.status.is_empty() {
                                span { class: if ticket.category == Some(StatusCategory::Done) { "text-ok" } else { "text-muted" },
                                    " · {ticket.status}"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A note with Edit, Delete, and Move… on hover; Edit swaps the text for
/// an input that saves on Enter and cancels on Escape.
#[component]
fn NoteRow(
    icon: ContextIcon,
    note: Note,
    show_icon: bool,
    placed: Option<Placed>,
    context_key: String,
    moving: Signal<bool>,
) -> Element {
    let state = use_context::<AppState>();
    let mut draft = use_signal(|| None::<String>);
    let day = time::day(
        note.created_at,
        Timestamp::now(),
        &TimeZone::system(),
        false,
    );
    let save_id = note.id.clone();
    let delete_id = note.id.clone();
    let original = note.text.clone();
    rsx! {
        div { class: "group flex min-h-[28px] items-center gap-2.5 pt-2 text-muted",
            if show_icon {
                span { class: icon.app_class(),
                    Icon { glyph: icon.into() }
                }
            }
            if let Some(text) = draft() {
                input {
                    class: "min-w-0 flex-1 bg-transparent text-text outline-none",
                    aria_label: "Edit note",
                    autofocus: true,
                    value: "{text}",
                    oninput: move |event| draft.set(Some(event.value())),
                    onkeydown: move |event| match event.key() {
                        Key::Enter => {
                            let text = draft.take().unwrap_or_default();
                            if text.trim() != original.trim() {
                                state.edit_note(save_id.clone(), text);
                            }
                        }
                        Key::Escape => draft.set(None),
                        _ => {}
                    },
                }
            } else {
                span { class: "min-w-0 flex-1 text-text [overflow-wrap:anywhere]", "{note.text}" }
                span { class: "invisible flex items-center group-focus-within:visible group-hover:visible",
                    button {
                        r#type: "button",
                        class: "btn-text",
                        onclick: move |_| draft.set(Some(note.text.clone())),
                        "Edit"
                    }
                    button {
                        r#type: "button",
                        class: "btn-text",
                        onclick: move |_| state.delete_note(delete_id.clone()),
                        "Delete"
                    }
                    PlacementButtons { context_key, placed, moving }
                }
            }
            span { class: "text-xs", "{day}" }
        }
    }
}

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
fn review_summary(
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
/// set by hand, and its one-click fix.
#[component]
fn ContextHeader(
    review_actions: Option<Element>,
    icon: ContextIcon,
    place: String,
    url: Option<String>,
    context_key: String,
    status: String,
    manual: Option<ContextStatus>,
    done: bool,
    action: Option<Action>,
    show_icon: bool,
    show_done: bool,
    /// Opens the add-link form, for a ticket
    linking: Option<Signal<bool>>,
    /// How the user placed the context by hand, if they did
    placed: Option<Placed>,
    /// Opens the move form
    moving: Signal<bool>,
) -> Element {
    let placement_key = context_key.clone();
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
                if let Some(url) = url {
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
                status,
                manual,
                done,
            }
            if show_done {
                QuickDoneButton {
                    context_key,
                    quick: view::QuickDone::new(manual, done),
                }
            }
            if let Some(action) = action {
                ActionButton { action }
            }
            if let Some(mut linking) = linking {
                button {
                    r#type: "button",
                    class: "btn-text text-xs",
                    aria_expanded: if linking() { "true" } else { "false" },
                    onclick: move |_| linking.toggle(),
                    "Add link…"
                }
            }
            PlacementButtons { context_key: placement_key, placed, moving }
            if let Some(actions) = review_actions {
                {actions}
            }
        }
    }
}

/// Applies a one-click fix.
#[component]
pub fn ActionButton(action: Action) -> Element {
    let state = use_context::<AppState>();
    let pending = state.pending_action.read().as_ref() == Some(&action);
    let label = view::action_label(&action);
    rsx! {
        button {
            r#type: "button",
            class: "btn btn-primary btn-small",
            disabled: pending,
            onclick: move |_| state.perform(action.clone()),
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
fn PlacementButtons(context_key: String, placed: Option<Placed>, moving: Signal<bool>) -> Element {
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

/// Picks the work item a context moves to: its own, or another open one
/// found by typing part of its title, project, or ticket key. Enter takes
/// the first match and Escape closes.
#[component]
fn MoveForm(from: ThreadId, context_key: String, moving: Signal<bool>) -> Element {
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

/// A ticket's or pull request's description in mrkdwn, showing the ticket's
/// `attachments` where it refers to them. A long one folds to its first lines
/// until the user unfolds it, which lasts while the app runs. Renders nothing
/// when it is empty.
#[component]
fn Description(
    #[props(default)] review: bool,
    text: String,
    fold_key: String,
    #[props(default)] attachments: Arc<[Attachment]>,
) -> Element {
    let state = use_context::<AppState>();
    let unfolded_key = fold_key.clone();
    let unfolded = use_memo(move || state.unfolded.read().contains(&unfolded_key))();
    let mut blocks = mrkdwn::parse(&text);
    if blocks.is_empty() {
        return rsx! {};
    }
    let folded = if review {
        view::review_preview(&blocks)
    } else {
        view::folded_len(&blocks).map(|len| blocks.iter().take(len).cloned().collect())
    };
    let folds = folded.is_some();
    if let (Some(folded), false) = (folded, unfolded) {
        blocks = folded;
    }
    rsx! {
        div { class: "flex max-w-[75ch] flex-col gap-1.5 pt-3 text-[14px] leading-[1.6] [overflow-wrap:anywhere]",
            for (index, block) in blocks.into_iter().enumerate() {
                MessageBlock {
                    key: "{index}",
                    block,
                    attachments: Arc::clone(&attachments),
                }
            }
            if folds {
                FoldToggle { fold_key, unfolded, what: "description" }
            }
        }
    }
}

/// A ticket's description, then its latest comments below a rule, with a
/// link to the ticket standing in for older ones.
#[component]
fn TicketDiscussion(
    discussion: Discussion,
    url: String,
    fold_key: String,
    unread_since: Option<Timestamp>,
) -> Element {
    let described = !discussion.description.trim().is_empty();
    let earlier = match discussion.earlier {
        0 => None,
        1 => Some("1 earlier comment in Jira".to_owned()),
        count => Some(format!("{count} earlier comments in Jira")),
    };
    let attachments: Arc<[Attachment]> = Arc::from(discussion.attachments);
    rsx! {
        Description {
            text: discussion.description,
            fold_key: fold_key.clone(),
            attachments: Arc::clone(&attachments),
        }
        if let Some(earlier) = earlier {
            a {
                class: "block pt-4 text-xs text-muted hover:text-text",
                href: "{url}",
                "{earlier}"
            }
        }
        Messages {
            messages: discussion.comments,
            ruled: described && discussion.earlier == 0,
            fold_key: Some(fold_key),
            unread_since,
            attachments,
        }
    }
}

/// Messages under their context: a pull request's unanswered review
/// comments or a ticket's comments. `ruled` draws a rule above the first,
/// to set them apart from a description. With a `fold_key`, long messages
/// other than the latest fold like a description. A "New" divider sits
/// above the first message someone else wrote after `unread_since`.
/// A ticket's comments show its `attachments` where they refer to them.
#[component]
fn Messages(
    messages: Vec<Message>,
    ruled: bool,
    fold_key: Option<String>,
    unread_since: Option<Timestamp>,
    #[props(default)] attachments: Arc<[Attachment]>,
) -> Element {
    let now = Timestamp::now();
    let first_unread = view::first_unread(&messages, unread_since);
    let headers = (0..messages.len())
        .map(|index| view::starts_group(&messages, index) || first_unread == Some(index))
        .collect::<Vec<_>>();
    let latest = messages.len().saturating_sub(1);
    rsx! {
        for ((index, message), header) in messages.into_iter().enumerate().zip(headers) {
            div { key: "{index}",
                if first_unread == Some(index) {
                    NewDivider {}
                }
                MessageRow {
                    fold_key: fold_key
                        .as_ref()
                        .filter(|_| index < latest)
                        .map(|prefix| {
                            format!(
                                "{prefix}/{}",
                                message.url.as_deref().unwrap_or(&message.at.to_string()),
                            )
                        }),
                    age: header.then(|| time::age(message.at, now)),
                    message,
                    rule: header && (index > 0 || ruled) && first_unread != Some(index),
                    attachments: Arc::clone(&attachments),
                }
            }
        }
    }
}

/// Where the messages the user has not read begin
#[component]
fn NewDivider() -> Element {
    rsx! {
        div {
            class: "flex items-center gap-2.5 pt-4 text-xs text-link",
            role: "separator",
            span { class: "h-px flex-1 bg-link/25" }
            "New"
            span { class: "h-px flex-1 bg-link/25" }
        }
    }
}

/// A Slack conversation under its header. Earlier messages fold behind a
/// toggle in threads someone else started; a divider marks where the
/// messages the user has not read begin, and a link stands in for dropped
/// ones.
#[component]
fn SlackConversation(slack: SlackThread, unread_since: Option<Timestamp>) -> Element {
    let mut open = use_signal(|| false);
    let now = Timestamp::now();
    let history = view::slack_history(&slack);
    let show_earlier = !history.fold || open();
    let earlier_count = history.earlier.len();
    let divider_at = view::first_unread(&slack.messages, unread_since)
        .filter(|&index| show_earlier || index >= earlier_count);
    let hidden = earlier_count.saturating_add(slack.skipped);
    let fold_label = if open() {
        "Hide earlier messages".to_owned()
    } else if hidden == 1 {
        "1 earlier message".to_owned()
    } else {
        format!("{hidden} earlier messages")
    };
    let first_visible = if show_earlier { 0 } else { earlier_count };
    // Messages after a fold, a divider, or a gap repeat their author, and
    // only the groups that follow another group get a rule above them.
    let follows_break = |index: usize| {
        index == first_visible || divider_at == Some(index) || (slack.skipped > 0 && index == 1)
    };
    let row_meta = (first_visible..slack.messages.len())
        .map(|index| {
            let starts = view::starts_group(&slack.messages, index);
            let rule = starts && !follows_break(index);
            (starts || follows_break(index), rule)
        })
        .collect::<Vec<_>>();
    let fold = history.fold;
    let skipped = slack.skipped;
    let permalink = slack.permalink;
    let visible = slack
        .messages
        .into_iter()
        .enumerate()
        .skip(first_visible)
        .zip(row_meta);
    rsx! {
        if fold {
            button {
                r#type: "button",
                class: "flex cursor-pointer items-center gap-1.5 pt-3 text-muted hover:text-text",
                aria_expanded: open(),
                onclick: move |_| open.toggle(),
                span { class: "chevron inline-flex",
                    Icon { glyph: Glyph::ChevronRight }
                }
                "{fold_label}"
            }
        }
        for ((index, message), (header, rule)) in visible {
            div { key: "{index}",
                if divider_at == Some(index) {
                    NewDivider {}
                }
                MessageRow {
                    age: header.then(|| time::age(message.at, now)),
                    message,
                    rule,
                    fold_key: None,
                }
                if index == 0 && skipped > 0 {
                    a {
                        class: "block pt-3 text-xs text-muted hover:text-text",
                        href: "{permalink}",
                        "{skipped} more in Slack"
                    }
                }
            }
        }
    }
}

/// One message, under an author line with its age when it starts a group of
/// messages, and below a rule when that group follows another. The user's own
/// messages are dimmed. With a `fold_key`, a long message folds to its first
/// lines until the user unfolds it.
#[component]
fn MessageRow(
    message: Message,
    age: Option<String>,
    rule: bool,
    fold_key: ReadSignal<Option<String>>,
    #[props(default)] attachments: Arc<[Attachment]>,
) -> Element {
    let state = use_context::<AppState>();
    let unfolded = use_memo(move || {
        fold_key
            .read()
            .as_ref()
            .is_none_or(|key| state.unfolded.read().contains(key))
    })();
    let author = if message.from_me {
        "You"
    } else {
        &message.author.name
    };
    let mut blocks = mrkdwn::parse(&message.text);
    let fold_key = fold_key.read().clone();
    let folds = fold_key.as_ref().and_then(|_| view::folded_len(&blocks));
    if let (Some(len), false) = (folds, unfolded) {
        blocks.truncate(len);
    }
    let spacing = match (age.is_some(), rule) {
        (true, true) => "mt-4 border-t border-border-strong pt-4",
        (true, false) => "pt-3",
        (false, _) => "pt-1.5",
    };
    rsx! {
        div {
            class: "flex flex-col gap-1.5 text-[14px] leading-[1.6] [overflow-wrap:anywhere]",
            class: "{spacing}",
            class: if message.from_me { "text-text/80" },
            if let Some(age) = age {
                div { class: "flex items-baseline gap-2",
                    span {
                        class: "font-semibold",
                        class: if message.from_me { "text-sidebar-muted" } else { "text-title" },
                        "{author}"
                    }
                    span { class: "text-xs text-muted", "{age}" }
                }
            }
            for (index, block) in blocks.into_iter().enumerate() {
                MessageBlock {
                    key: "{index}",
                    block,
                    attachments: Arc::clone(&attachments),
                }
            }
            if let (Some(_), Some(fold_key)) = (folds, fold_key) {
                FoldToggle { fold_key, unfolded, what: "comment" }
            }
        }
    }
}

/// Unfolds or folds the long text under `fold_key`, for as long as the app
/// runs.
#[component]
fn FoldToggle(fold_key: String, unfolded: bool, what: &'static str) -> Element {
    let state = use_context::<AppState>();
    let label = if unfolded {
        "Show less".to_owned()
    } else {
        format!("Show full {what}")
    };
    rsx! {
        button {
            r#type: "button",
            class: "flex cursor-pointer items-center gap-1.5 pt-1 text-xs text-muted hover:text-text",
            aria_expanded: unfolded,
            onclick: move |_| {
                let mut set = state.unfolded;
                let mut set = set.write();
                if !set.remove(&fold_key) {
                    set.insert(fold_key.clone());
                }
            },
            span { class: "chevron inline-flex",
                Icon { glyph: Glyph::ChevronRight }
            }
            "{label}"
        }
    }
}

/// One line, list item, quote, code block, or attachment of a Slack
/// message. List markers hang in their own column, and nested items sit
/// under the text of the item above. Attachments come from `attachments`.
#[component]
fn MessageBlock(block: Block, #[props(default)] attachments: Arc<[Attachment]>) -> Element {
    match block {
        Block::Line(spans) => {
            let heading = spans
                .iter()
                .all(|span| matches!(span, Span::Text { style, .. } if style.bold));
            rsx! {
                div { class: if heading { "text-[15px]" },
                    Spans { spans, attachments }
                }
            }
        }
        Block::Quote(spans) => rsx! {
            div { class: "border-l-2 border-faint pl-3 text-sidebar-muted",
                Spans { spans, attachments }
            }
        },
        Block::Item {
            marker,
            spans,
            nested,
        } => rsx! {
            div {
                class: "grid gap-x-1",
                class: if nested { "ml-[26px] grid-cols-[18px_1fr] text-sidebar-muted" } else { "grid-cols-[22px_1fr]" },
                span { class: "text-muted tabular-nums", "{marker}" }
                div { class: "min-w-0",
                    Spans { spans, attachments }
                }
            }
        },
        Block::Code(code) => rsx! {
            pre { class: "my-0.5 overflow-x-auto rounded-lg border border-selected bg-hover px-3.5 py-2.5 font-mono text-xs leading-[1.6] text-text/85",
                "{code}"
            }
        },
        Block::Table { head, rows } => rsx! {
            div { class: "my-0.5 overflow-x-auto rounded-lg border border-selected",
                table { class: "w-max min-w-full border-collapse text-[13px] tabular-nums",
                    if let Some(head) = head {
                        thead { class: "border-b border-selected bg-hover text-left",
                            tr {
                                for (index, cell) in head.into_iter().enumerate() {
                                    th {
                                        key: "{index}",
                                        class: "px-3 py-1.5 font-semibold text-title",
                                        Spans {
                                            spans: cell,
                                            attachments: Arc::clone(&attachments),
                                        }
                                    }
                                }
                            }
                        }
                    }
                    tbody { class: "divide-y divide-selected",
                        for (index, row) in rows.into_iter().enumerate() {
                            tr { key: "{index}",
                                for (column, cell) in row.into_iter().enumerate() {
                                    td {
                                        key: "{column}",
                                        class: "px-3 py-1.5 align-top",
                                        Spans {
                                            spans: cell,
                                            attachments: Arc::clone(&attachments),
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
        Block::Attachment { id, label } => {
            match attachments.iter().find(|file| file.id == id).cloned() {
                Some(file) if file.shows_inline() => rsx! {
                    AttachedImage { file }
                },
                Some(file) => rsx! {
                    div {
                        FileLink { file }
                    }
                },
                None => rsx! {
                    div { class: "text-muted", "{label}" }
                },
            }
        }
        Block::Gap => rsx! {
            div { class: "h-1" }
        },
    }
}

/// An image attached to a ticket, loaded through the backend when it first
/// shows. Until then, or when it cannot load, it is listed like any file.
/// Clicking it opens the attachment in Jira.
#[component]
fn AttachedImage(file: ReadSignal<Attachment>) -> Element {
    let image = use_resource(move || {
        let id = file.read().id.clone();
        async move { api::jira_attachment(id).await }
    });
    let file = file();
    match &*image.read() {
        Some(Ok(src)) => rsx! {
            a {
                class: "my-1 block w-fit max-w-full",
                href: "{file.url}",
                "data-tip": "{file.filename}",
                img {
                    class: "max-h-[480px] max-w-full rounded border border-line",
                    src: "{src}",
                    alt: "{file.filename}",
                }
            }
        },
        Some(Err(_)) => rsx! {
            div {
                FileLink { file }
                span { class: "text-xs text-muted", " · could not load the image" }
            }
        },
        None => rsx! {
            div {
                FileLink { file }
            }
        },
    }
}

/// A file attached to a ticket as its name, which opens it in Jira, and its
/// size
#[component]
fn FileLink(file: Attachment) -> Element {
    let size = file.size_label();
    rsx! {
        a { class: "text-link hover:underline", href: "{file.url}", "{file.filename}" }
        span { class: "text-xs text-muted tabular-nums", " {size}" }
    }
}

/// Styled text, with mentions of the user highlighted and attached files
/// named from `attachments`.
#[component]
fn Spans(spans: Vec<Span>, #[props(default)] attachments: Arc<[Attachment]>) -> Element {
    let state = use_context::<AppState>();
    let names = state.mention_names.read();
    rsx! {
        for (index, span) in spans.into_iter().enumerate() {
            match span {
                Span::Text { text, style } => rsx! {
                    span {
                        key: "{index}",
                        class: if style.bold { "font-semibold" },
                        class: if style.italic { "italic" },
                        class: if style.strike { "line-through" },
                        if names.is_empty() || !text.contains('@') {
                            "{text}"
                        } else {
                            for (part, mention) in view::mention_parts(&text, &names) {
                                if mention {
                                    mark { class: "mention-me", "{part}" }
                                } else {
                                    "{part}"
                                }
                            }
                        }
                    }
                },
                Span::Code(code) => rsx! {
                    code {
                        key: "{index}",
                        class: "rounded bg-control px-[5px] py-px font-mono text-xs",
                        "{code}"
                    }
                },
                Span::Link { label, url } => rsx! {
                    a { key: "{index}", class: "text-link hover:underline", href: "{url}", "{label}" }
                },
                Span::Attachment { id, label } => {
                    let file = attachments.iter().find(|file| file.id == id).cloned();
                    rsx! {
                        span { key: "{index}",
                            if let Some(file) = file {
                                FileLink { file }
                            } else {
                                "{label}"
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The note field of item `target`, or of the new-note composer
pub fn composer_id(target: Option<&ThreadId>) -> String {
    target.map_or_else(|| "note-new".to_owned(), |id| format!("note-{id}"))
}

/// Adds a note to `target`, or starts a note thread without one. Escape
/// closes the new-note composer.
#[component]
pub fn Composer(target: Option<ThreadId>, #[props(default)] compact: bool) -> Element {
    let state = use_context::<AppState>();
    let mut text = use_signal(String::new);
    let new_note = target.is_none();
    let placeholder = if compact {
        "Add note"
    } else if target.is_some() {
        "Add a note"
    } else {
        "New note"
    };
    let submit = use_callback({
        let target = target.clone();
        move |()| {
            let note = text.read().trim().to_owned();
            if note.is_empty() {
                return;
            }
            text.set(String::new());
            state.add_note(target.clone(), note, move |unsaved| {
                // The composer may be gone once the request fails.
                if let Ok(mut text) = text.try_write() {
                    *text = unsaved;
                }
            });
        }
    });
    rsx! {
        div {
            class: "flex items-center gap-2 rounded-md border py-0.5 pr-0.5",
            class: if compact { "review-composer" } else { "min-w-[200px] flex-1 border-border-strong bg-control pl-2.5" },
            if compact {
                label { r#for: composer_id(target.as_ref()), class: "cursor-text",
                    Icon { glyph: Glyph::Pencil }
                }
            }
            input {
                id: composer_id(target.as_ref()),
                class: "min-w-0 flex-1 bg-transparent py-1 text-text outline-none placeholder:text-muted",
                aria_label: placeholder,
                placeholder,
                autofocus: target.is_none(),
                value: "{text}",
                oninput: move |event| text.set(event.value()),
                onkeydown: move |event| match event.key() {
                    Key::Enter => submit.call(()),
                    Key::Escape if new_note => {
                        let mut composing = state.composing;
                        composing.set(false);
                    }
                    _ => {}
                },
            }
            button {
                r#type: "button",
                class: "btn-icon",
                "data-tip": "Save note",
                aria_label: "Save note",
                onclick: move |_| submit.call(()),
                Icon { glyph: Glyph::ArrowUp }
            }
        }
    }
}
