//! The selected thread: a header, its contexts, and a note composer.

use crate::{
    api::StandupDraft,
    domain::{Action, Context, Message, Note, Thread, ThreadId},
    ui::{
        AppState, Standup,
        badge::{Badge, BadgeMark},
        icons::{Glyph, Icon},
        sidebar::MarkButtons,
        time, use_replay,
        view::{self, ContextIcon},
    },
};
use dioxus::prelude::*;
use jiff::{Timestamp, tz::TimeZone};
use std::sync::Arc;

#[component]
pub fn ThreadPanel() -> Element {
    let state = use_context::<AppState>();
    // Memoize the selected Arc<Thread> so updates to unrelated threads in
    // state.inbox short-circuit via Arc::ptr_eq and skip re-rendering the panel.
    let selected_thread = use_memo(move || state.selected_thread());
    let thread = selected_thread();
    let target = thread.as_ref().map(|thread| thread.id.clone());
    // Cross-fades the panel whenever another thread is selected.
    let swap = use_replay(target.clone()).class("swap-a", "swap-b");
    let standup = state.standup.read().clone();
    if standup != Standup::Closed {
        return rsx! {
            main { class: "swap-a flex min-w-0 flex-1 flex-col bg-canvas",
                StandupPanel { standup }
            }
        };
    }
    rsx! {
        main { class: "flex min-w-0 flex-1 flex-col bg-canvas",
            div { class: "min-h-0 flex-1 overflow-y-auto",
                if let Some(thread) = thread {
                    div { class: "mx-auto max-w-[720px] space-y-7 px-10 pt-7 pb-6 {swap}",
                        Header { thread: Arc::clone(&thread) }
                        for context in &thread.contexts {
                            ContextBlock {
                                key: "{view::context_key(&context.context)}",
                                context: context.context.clone(),
                                action: view::context_action(&context.context, &thread.actions).cloned(),
                            }
                        }
                    }
                }
            }
            Composer { key: "{target:?}", target }
        }
    }
}

#[component]
fn Header(thread: Arc<Thread>) -> Element {
    let subtitle = view::row_subtitle(&thread);
    rsx! {
        div { class: "flex items-center gap-2.5",
            BadgeMark { badge: Badge::for_thread(&thread) }
            h1 { class: "min-w-0 truncate text-xl font-semibold tracking-[-0.01em] text-text",
                "{thread.title}"
            }
            span { class: "shrink-0 text-muted", "{subtitle}" }
            span { class: "ml-auto shrink-0",
                MarkButtons { id: thread.id.clone(), state: thread.state }
            }
        }
    }
}

#[component]
fn ContextBlock(context: Context, action: Option<Action>) -> Element {
    let icon = ContextIcon::for_context(&context);
    let status = view::status(&context);
    match context {
        Context::Ticket(ticket) => rsx! {
            ContextHeader {
                icon,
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
                        icon,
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
                        icon,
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
        Context::Note(note) => rsx! {
            NoteRow { icon, note }
        },
    }
}

/// A note with Edit and Delete on hover; Edit swaps the text for an input
/// that saves on Enter and cancels on Escape.
#[component]
fn NoteRow(icon: ContextIcon, note: Note) -> Element {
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
        div { class: "group flex min-h-[26px] items-center gap-2.5 text-muted",
            span { class: icon.app_class(),
                Icon { glyph: icon.into() }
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
                span { class: "min-w-0 flex-1", "{note.text}" }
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
                }
            }
            span { class: "text-xs", "{day}" }
        }
    }
}

/// Icon, linked name, muted status, and the context's one-click fix.
#[component]
fn ContextHeader(
    icon: ContextIcon,
    name: String,
    url: String,
    mono: bool,
    status: String,
    action: Option<Action>,
) -> Element {
    let state = use_context::<AppState>();
    let pending = action.is_some() && *state.pending_action.read() == action;
    rsx! {
        div { class: "flex min-h-[28px] items-center gap-2.5",
            span { class: icon.app_class(),
                Icon { glyph: icon.into() }
            }
            a {
                class: "font-semibold text-text hover:underline",
                class: if mono { "font-mono text-xs" },
                href: "{url}",
                "{name}"
            }
            span { class: "truncate text-muted", "{status}" }
            if let Some(action) = action {
                button {
                    r#type: "button",
                    class: "btn btn-primary ml-auto",
                    disabled: pending,
                    onclick: move |_| state.perform(action.clone()),
                    if pending {
                        "{view::action_label(&action)}…"
                    } else {
                        "{view::action_label(&action)}"
                    }
                }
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
                class: "flex items-baseline gap-3 pt-2.5 pl-6",
                span { class: "w-14 shrink-0 truncate text-sidebar-muted", "{message.author.name}" }
                span { class: "min-w-0 flex-1 leading-normal", "{message.text}" }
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
        div { class: "mx-auto w-full max-w-[720px] px-10 pb-[18px]",
            div { class: "flex items-center gap-2 rounded-lg border border-border-strong bg-control py-1.5 pr-1.5 pl-3",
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
                    "data-tip": "Save note",
                    aria_label: "Save note",
                    onclick: move |_| submit.call(()),
                    Icon { glyph: Glyph::ArrowUp }
                }
            }
        }
    }
}

/// The standup draft, ready to copy. It is never posted anywhere.
#[component]
fn StandupPanel(standup: Standup) -> Element {
    let state = use_context::<AppState>();
    let mut copied = use_signal(|| false);
    let draft = match standup {
        Standup::Ready(draft) => Some(draft),
        Standup::Drafting | Standup::Closed => None,
    };
    let text = draft.as_ref().map(StandupDraft::text);
    rsx! {
        div { class: "mx-auto flex w-full max-w-[720px] items-center gap-2.5 px-10 pt-7 pb-2",
            h1 { class: "text-xl font-semibold tracking-[-0.01em] text-text", "Standup draft" }
            span { class: "ml-auto flex items-center gap-1.5",
                if let Some(text) = text {
                    button {
                        r#type: "button",
                        class: "btn",
                        onclick: move |_| {
                            let text = text.clone();
                            async move {
                                let eval = document::eval(COPY_SCRIPT);
                                let done = eval.send(text).is_ok()
                                    && eval.join::<bool>().await.unwrap_or(false);
                                copied.set(done);
                            }
                        },
                        if copied() {
                            "Copied"
                        } else {
                            "Copy"
                        }
                    }
                }
                button {
                    r#type: "button",
                    class: "btn",
                    onclick: move |_| {
                        let mut standup = state.standup;
                        standup.set(Standup::Closed);
                    },
                    "Close"
                }
            }
        }
        div { class: "min-h-0 flex-1 overflow-y-auto",
            div { class: "mx-auto max-w-[720px] space-y-5 px-10 pt-5 pb-6",
                match draft {
                    None => rsx! {
                        p { class: "text-muted", "Drafting…" }
                    },
                    Some(StandupDraft::Items { since_last_meeting, next_work, blockers }) => {
                        rsx! {
                            DraftItem { number: 1, text: since_last_meeting }
                            DraftItem { number: 2, text: next_work }
                            DraftItem { number: 3, text: blockers }
                        }
                    }
                    Some(StandupDraft::Unparsed { raw, problem }) => rsx! {
                        p { class: "text-muted", "The reply was not in the expected format: {problem}" }
                        p { white_space: "pre-wrap", "{raw}" }
                    },
                }
            }
        }
    }
}

#[component]
fn DraftItem(number: u8, text: String) -> Element {
    rsx! {
        div { class: "flex items-baseline gap-2.5",
            span { class: "text-muted", "{number}." }
            p { class: "min-w-0 flex-1 text-text", "{text}" }
        }
    }
}

/// Copies the text it receives to the clipboard and answers `true`.
const COPY_SCRIPT: &str = "await navigator.clipboard.writeText(await dioxus.recv()); return true;";
