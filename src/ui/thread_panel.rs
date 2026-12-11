//! The selected thread: a header, its contexts, and a note composer.

use crate::{
    api::StandupDraft,
    domain::{Action, Context, Message, Note, SlackThread, Thread, ThreadId},
    mrkdwn::{self, Block, Span},
    ui::{
        AppState, Standup,
        badge::{Badge, BadgeMark},
        icons::{Glyph, Icon},
        sidebar::MarkButtons,
        time,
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
    let standup = state.standup.read().clone();
    if standup != Standup::Closed {
        return rsx! {
            main { class: "fade-in flex min-w-0 flex-1 flex-col bg-canvas",
                StandupPanel { standup }
            }
        };
    }
    rsx! {
        main { class: "flex min-w-0 flex-1 flex-col bg-canvas",
            div { class: "min-h-0 flex-1 overflow-y-auto",
                if let Some(thread) = thread {
                    div { class: "mx-auto max-w-[720px] space-y-7 px-10 pt-7 pb-6",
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
        Context::Slack(slack) => rsx! {
            div {
                ContextHeader {
                    icon,
                    name: slack.channel_name.clone(),
                    url: slack.permalink.clone(),
                    mono: false,
                    status,
                    action,
                }
                SlackConversation { slack }
            }
        },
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
    let headers: Vec<bool> = (0..messages.len())
        .map(|index| view::starts_group(&messages, index))
        .collect();
    rsx! {
        for ((index, message), header) in messages.into_iter().enumerate().zip(headers) {
            MessageRow {
                key: "{index}",
                message,
                now,
                header,
            }
        }
    }
}

/// A Slack conversation under its header. Earlier messages fold behind a
/// toggle in threads someone else started; a divider marks where the
/// unanswered messages begin, and a link stands in for dropped ones.
#[component]
fn SlackConversation(slack: SlackThread) -> Element {
    let mut open = use_signal(|| false);
    let now = Timestamp::now();
    let history = view::slack_history(&slack);
    let show_earlier = !history.fold || open();
    let earlier_count = history.earlier.len();
    let divider_at =
        (show_earlier && earlier_count > 0 && !history.new.is_empty()).then_some(earlier_count);
    let hidden = earlier_count.saturating_add(slack.skipped);
    let fold_label = if open() {
        "Hide earlier messages".to_owned()
    } else if hidden == 1 {
        "1 earlier message".to_owned()
    } else {
        format!("{hidden} earlier messages")
    };
    let first_visible = if show_earlier { 0 } else { earlier_count };
    // Messages after a fold, a divider, or a gap repeat their author
    let header = |index: usize| {
        index == first_visible
            || divider_at == Some(index)
            || (slack.skipped > 0 && index == 1)
            || view::starts_group(&slack.messages, index)
    };
    let visible = slack
        .messages
        .iter()
        .cloned()
        .enumerate()
        .skip(first_visible)
        .map(|(index, message)| (index, message, header(index)));
    rsx! {
        if history.fold {
            button {
                r#type: "button",
                class: "flex cursor-pointer items-center gap-1.5 pt-2.5 pl-6 text-muted hover:text-text",
                aria_expanded: open(),
                onclick: move |_| open.toggle(),
                span { class: "chevron inline-flex",
                    Icon { glyph: Glyph::ChevronRight }
                }
                "{fold_label}"
            }
        }
        for (index, message, header) in visible {
            div { key: "{index}",
                if divider_at == Some(index) {
                    div { class: "flex items-center gap-2.5 pt-3 pl-6 text-xs text-link",
                        span { class: "h-px flex-1 bg-link/25" }
                        "New"
                        span { class: "h-px flex-1 bg-link/25" }
                    }
                }
                MessageRow { message, now, header }
                if index == 0 && slack.skipped > 0 {
                    a {
                        class: "block pt-2.5 pl-6 text-xs text-muted hover:text-text",
                        href: "{slack.permalink}",
                        "{slack.skipped} more in Slack"
                    }
                }
            }
        }
    }
}

/// One message, under an author line with its age when it starts a group.
/// The user's own messages are dimmed.
#[component]
fn MessageRow(message: Message, now: Timestamp, header: bool) -> Element {
    let author = if message.from_me {
        "You"
    } else {
        &message.author.name
    };
    let blocks = mrkdwn::parse(&message.text);
    rsx! {
        div {
            class: "pl-6 leading-relaxed [overflow-wrap:anywhere]",
            class: if header { "pt-3.5" } else { "pt-1" },
            class: if message.from_me { "text-sidebar-muted" },
            if header {
                div { class: "flex items-baseline gap-2 pb-0.5",
                    span { class: if message.from_me { "font-medium" } else { "font-semibold text-title" },
                        "{author}"
                    }
                    span { class: "text-xs text-muted", {time::age(message.at, now)} }
                }
            }
            for (index, block) in blocks.into_iter().enumerate() {
                MessageBlock { key: "{index}", block }
            }
        }
    }
}

/// One line, list item, quote, or code block of a Slack message.
#[component]
fn MessageBlock(block: Block) -> Element {
    match block {
        Block::Line(spans) => rsx! {
            div {
                Spans { spans }
            }
        },
        Block::Quote(spans) => rsx! {
            div { class: "border-l-2 border-faint pl-3 text-sidebar-muted",
                Spans { spans }
            }
        },
        Block::Item { marker, spans } => rsx! {
            div { class: "flex gap-2",
                span { class: "min-w-3 shrink-0 text-muted tabular-nums", "{marker}" }
                div { class: "min-w-0",
                    Spans { spans }
                }
            }
        },
        Block::Code(code) => rsx! {
            pre { class: "my-1 overflow-x-auto rounded-md bg-control px-3 py-2 font-mono text-xs leading-relaxed",
                "{code}"
            }
        },
        Block::Gap => rsx! {
            div { class: "h-2" }
        },
    }
}

#[component]
fn Spans(spans: Vec<Span>) -> Element {
    rsx! {
        for (index, span) in spans.into_iter().enumerate() {
            match span {
                Span::Text { text, style } => rsx! {
                    span {
                        key: "{index}",
                        class: if style.bold { "font-semibold" },
                        class: if style.italic { "italic" },
                        class: if style.strike { "line-through" },
                        "{text}"
                    }
                },
                Span::Code(code) => rsx! {
                    code { key: "{index}", class: "rounded bg-control px-1 py-px font-mono text-xs", "{code}" }
                },
                Span::Link { label, url } => rsx! {
                    a { key: "{index}", class: "text-link hover:underline", href: "{url}", "{label}" }
                },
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
