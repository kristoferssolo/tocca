//! The selected thread: a header, its contexts, and a note composer.

use dioxus::prelude::*;
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::domain::{Action, Context, Message, Thread, ThreadId};
use crate::ui::AppState;
use crate::ui::badge::{Badge, BadgeMark};
use crate::ui::icons::{Glyph, Icon};
use crate::ui::sidebar::MarkButtons;
use crate::ui::time;
use crate::ui::view::{self, ContextIcon};

#[component]
pub fn ThreadPanel() -> Element {
    let state = use_context::<AppState>();
    let thread = state.selected_thread();
    let target = thread.as_ref().map(|thread| thread.id.clone());
    rsx! {
        main { class: "flex min-w-0 flex-1 flex-col bg-panel",
            if let Some(thread) = thread {
                Header { thread: thread.clone() }
                div { class: "min-h-0 flex-1 overflow-y-auto",
                    div { class: "mx-auto max-w-[720px] space-y-5 px-6 pt-2 pb-6",
                        for (index, context) in thread.contexts.iter().enumerate() {
                            ContextBlock {
                                key: "{index}",
                                context: context.context.clone(),
                                actions: thread.actions.clone(),
                            }
                        }
                    }
                }
            } else {
                div { class: "flex-1" }
            }
            Composer { key: "{target:?}", target }
        }
    }
}

#[component]
fn Header(thread: Thread) -> Element {
    rsx! {
        div { class: "flex items-center gap-2.5 px-5 py-3",
            BadgeMark { badge: Badge::for_thread(&thread) }
            h1 { class: "min-w-0 truncate text-sm font-medium text-white", "{thread.title}" }
            span { class: "ml-auto",
                MarkButtons { id: thread.id.clone(), state: thread.state }
            }
        }
    }
}

#[component]
fn ContextBlock(context: Context, actions: Vec<Action>) -> Element {
    let glyph = Glyph::from(ContextIcon::for_context(&context));
    let status = view::status(&context);
    let action = view::action_label(&context, &actions);
    match context {
        Context::Ticket(ticket) => rsx! {
            ContextHeader {
                glyph,
                name: ticket.key.to_string(),
                url: ticket.url,
                mono: true,
                status,
                action,
            }
        },
        Context::PullRequest(pr) => {
            let repo = pr.repo.rsplit('/').next().unwrap_or(&pr.repo);
            rsx! {
                div {
                    ContextHeader {
                        glyph,
                        name: format!("{repo}#{}", pr.number),
                        url: pr.url,
                        mono: true,
                        status,
                        action,
                    }
                    Messages { messages: pr.unanswered }
                }
            }
        }
        Context::Slack(slack) => {
            let unanswered = view::unanswered(&slack).to_vec();
            rsx! {
                div {
                    ContextHeader {
                        glyph,
                        name: slack.channel_name,
                        url: slack.permalink,
                        mono: false,
                        status,
                        action,
                    }
                    Messages { messages: unanswered }
                }
            }
        }
        Context::Note(note) => {
            let day = time::day(
                note.created_at,
                Timestamp::now(),
                &TimeZone::system(),
                false,
            );
            rsx! {
                div { class: "flex min-h-[26px] items-center gap-2.5 text-muted",
                    Icon { glyph }
                    span { class: "min-w-0 flex-1", "{note.text}" }
                    span { class: "text-xs", "{day}" }
                }
            }
        }
    }
}

/// Icon, linked name, muted status, and the context's one-click fix.
#[component]
fn ContextHeader(
    glyph: Glyph,
    name: String,
    url: String,
    mono: bool,
    status: String,
    action: Option<String>,
) -> Element {
    rsx! {
        div { class: "flex min-h-[26px] items-center gap-2.5",
            Icon { glyph }
            a {
                class: "hover:underline",
                class: if mono { "font-mono text-xs" },
                href: "{url}",
                "{name}"
            }
            span { class: "truncate text-muted", "{status}" }
            if let Some(action) = action {
                button { r#type: "button", class: "btn ml-auto", "{action}" }
            }
        }
    }
}

/// Messages that still wait on the user, indented under their context.
#[component]
fn Messages(messages: Vec<Message>) -> Element {
    let now = Timestamp::now();
    rsx! {
        for (index, message) in messages.into_iter().enumerate() {
            div {
                key: "{index}",
                class: "flex items-baseline gap-2.5 py-0.5 pl-6",
                span { class: "w-12 shrink-0 truncate text-muted", "{message.author.name}" }
                span { class: "min-w-0 flex-1", "{message.text}" }
                span { class: "shrink-0 text-xs text-muted", {time::age(message.at, now)} }
            }
        }
    }
}

/// Adds a note to the selected thread, or starts a note thread when nothing
/// is selected.
#[component]
fn Composer(target: Option<ThreadId>) -> Element {
    let state = use_context::<AppState>();
    let mut text = use_signal(String::new);
    let placeholder = if target.is_some() {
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
            state.add_note(target.as_ref(), note);
            text.set(String::new());
        }
    });
    rsx! {
        div { class: "mx-auto w-full max-w-[720px] px-6 pb-[18px]",
            div { class: "flex items-center gap-2 rounded-[14px] bg-field py-2 pr-2 pl-3.5",
                input {
                    class: "min-w-0 flex-1 bg-transparent py-1 text-text outline-none placeholder:text-muted",
                    aria_label: placeholder,
                    placeholder,
                    autofocus: target.is_none(),
                    value: "{text}",
                    oninput: move |event| text.set(event.value()),
                    onkeydown: move |event| {
                        if event.key() == Key::Enter {
                            submit.call(());
                        }
                    },
                }
                button {
                    r#type: "button",
                    class: "btn-icon",
                    title: "Save note",
                    aria_label: "Save note",
                    onclick: move |_| submit.call(()),
                    Icon { glyph: Glyph::ArrowUp }
                }
            }
        }
    }
}
