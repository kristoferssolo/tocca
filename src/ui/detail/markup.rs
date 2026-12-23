//! Rendering parsed `mrkdwn` blocks, inline spans, user mentions, and Jira
//! attachments.

use crate::{
    api,
    domain::Attachment,
    mrkdwn::{Block, Span},
    ui::{AppState, view},
};
use dioxus::prelude::*;
use std::sync::Arc;

/// One line, list item, quote, code block, or attachment of a Slack
/// message. List markers hang in their own column, and nested items sit
/// under the text of the item above. Attachments come from `attachments`.
#[component]
pub(super) fn MessageBlock(
    block: Block,
    #[props(default)] attachments: Arc<[Attachment]>,
) -> Element {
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
        Block::Suggestion { removed, added } => rsx! {
            div { class: "my-0.5 overflow-hidden rounded-lg border border-selected",
                div { class: "border-b border-selected bg-hover px-3.5 py-1.5 text-xs text-muted",
                    "Suggested change"
                }
                div { class: "overflow-x-auto py-1 font-mono text-xs leading-[1.6]",
                    div { class: "w-max min-w-full",
                        for (index, line) in removed.into_iter().enumerate() {
                            DiffLine {
                                key: "removed-{index}",
                                line,
                                added: false,
                            }
                        }
                        for (index, line) in added.into_iter().enumerate() {
                            DiffLine { key: "added-{index}", line, added: true }
                        }
                    }
                }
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

/// One line of a suggested change, marked and tinted as `added` or removed.
#[component]
fn DiffLine(line: String, added: bool) -> Element {
    let (marker, row, mark) = if added {
        ("+", "bg-pr-open/10", "text-pr-open")
    } else {
        ("-", "bg-pr-closed/10", "text-pr-closed")
    };
    rsx! {
        div { class: "flex whitespace-pre pr-3.5 text-text/85 {row}",
            span { class: "w-7 shrink-0 select-none text-center {mark}", "{marker}" }
            "{line}"
        }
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
