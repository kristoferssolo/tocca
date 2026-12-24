//! Descriptions, ticket discussions, pull request comments, Slack threads, and
//! long-text folding inside a context panel.

use crate::{
    domain::{Attachment, Discussion, Message, SlackThread},
    mrkdwn,
    ui::{
        AppState,
        detail::markup::MessageBlock,
        icons::{Glyph, Icon},
        time, view,
    },
};
use dioxus::prelude::*;
use jiff::Timestamp;
use std::sync::Arc;

/// A ticket's or pull request's description in mrkdwn, showing the ticket's
/// `attachments` where it refers to them. A long one folds to its first lines
/// until the user unfolds it, which lasts while the app runs. Renders nothing
/// when it is empty.
#[component]
pub(super) fn Description(
    #[props(default)] review: bool,
    text: ReadSignal<String>,
    fold_key: String,
    #[props(default)] attachments: Arc<[Attachment]>,
) -> Element {
    let state = use_context::<AppState>();
    let unfolded_key = fold_key.clone();
    let unfolded = use_memo(move || state.unfolded.read().contains(&unfolded_key))();
    let parsed = use_memo(move || mrkdwn::parse(&text.read()));
    let mut blocks = parsed.read().clone();
    if blocks.is_empty() {
        return rsx! {};
    }
    let folds = if review {
        let preview = view::review_preview(&blocks);
        let folds = preview.is_some();
        if let (Some(preview), false) = (preview, unfolded) {
            blocks = preview;
        }
        folds
    } else if let Some(len) = view::folded_len(&blocks) {
        if !unfolded {
            blocks.truncate(len);
        }
        true
    } else {
        false
    };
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
pub(super) fn TicketDiscussion(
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
pub(super) fn Messages(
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
pub(super) fn SlackConversation(slack: SlackThread, unread_since: Option<Timestamp>) -> Element {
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
    message: ReadSignal<Message>,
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
    let parsed = use_memo(move || mrkdwn::parse(&message.read().text));
    let message = message.read();
    let author = if message.from_me {
        "You"
    } else {
        &message.author.name
    };
    let mut blocks = parsed.read().clone();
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
