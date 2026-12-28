//! An expanded work item: its contexts' conversations and a note composer.

mod conversation;
mod forms;
mod header;
mod markup;
mod notes;
mod reviewers;

pub use crate::ui::detail::{
    forms::AddTicketForm,
    header::{QuickDoneButton, review_source},
    notes::{Composer, composer_id},
    reviewers::ContextActions,
};
use crate::{
    domain::{Context, StatusCategory, Thread, Turn},
    ui::{
        detail::{
            conversation::{Description, Messages, SlackConversation, TicketDiscussion},
            forms::{AddLinkForm, MoveForm},
            header::{ContextHeader, review_summary},
            notes::NoteRow,
        },
        view::{self, ContextIcon, RelationRow},
    },
};
use dioxus::prelude::*;
use jiff::Timestamp;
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
    let actions = if show_fix {
        let mut actions = view::ready_actions(&thread, context);
        actions.extend(view::context_action(context, &thread.actions).cloned());
        actions
    } else {
        Vec::new()
    };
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
                status: view::status(context).into_owned(),
                manual: thread_context.manual,
                done: thread_context.turn == Turn::Done,
                fixes: show_fix.then(|| (context.clone(), actions)),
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
