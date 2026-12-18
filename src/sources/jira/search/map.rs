use crate::{
    domain::{
        Attachment, Discussion, LinkDirection, Message, Person, RelatedTicket, Relations,
        StatusCategory, Ticket, TicketKey, TicketLink,
    },
    sources::jira::{
        JiraError,
        adf::{self, Files},
        search::model::{AttachmentEntry, Comment, CommentPage, Issue, IssueLink, LinkedIssue},
    },
};
use dioxus::logger::tracing::warn;
use jiff::Timestamp;
use serde_json::{Value, value::RawValue};
use std::collections::HashMap;

/// How many of a ticket's latest comments the panel shows
pub(super) const COMMENTS_SHOWN: usize = 10;

/// An issue's attachments on `site`, skipping and logging malformed ones. An id
/// must be a decimal number, since it becomes part of a path.
pub(super) fn attachments(site: &str, entries: Option<&[Box<RawValue>]>) -> Vec<Attachment> {
    entries
        .unwrap_or_default()
        .iter()
        .filter_map(|raw| {
            let entry = serde_json::from_str::<AttachmentEntry>(raw.get())
                .ok()
                .filter(|entry| {
                    !entry.id.is_empty() && entry.id.bytes().all(|byte| byte.is_ascii_digit())
                });
            let Some(entry) = entry else {
                warn!("Skipping a malformed Jira attachment");
                return None;
            };
            Some(Attachment {
                url: format!("{site}/rest/api/3/attachment/content/{}", entry.id),
                id: entry.id,
                filename: entry.filename,
                mime_type: entry.mime_type,
                size: entry.size,
            })
        })
        .collect()
}

/// Stands in for the ticket `key` the user added when Jira does not return
/// it, saying why in `reason`
pub fn unavailable(site: &str, key: TicketKey, reason: String) -> Ticket {
    Ticket {
        url: format!("{site}/browse/{key}"),
        summary: key.to_string(),
        key,
        status: "Unavailable".to_owned(),
        category: StatusCategory::ToDo,
        updated_at: Timestamp::UNIX_EPOCH,
        discussion: Discussion::default(),
        relations: Relations::default(),
        not_mine: true,
        unavailable: Some(reason),
    }
}

/// Maps a search result to a ticket. `site` is the base URL without a
/// trailing slash, used to build the ticket's browser link. `me` is the
/// user's account id; without it the assignee stands for the user.
/// `by_media_id` maps the Media Services ids learned for some attachments to
/// their attachment ids.
pub fn ticket(
    site: &str,
    issue: Issue,
    me: Option<&str>,
    by_media_id: HashMap<String, String>,
) -> Result<Ticket, JiraError> {
    let Issue { key, fields } = issue;
    let key = TicketKey::parse(&key).ok_or(JiraError::InvalidTicketKey(key))?;
    let Some(category) = category(&fields.status.status_category.key) else {
        return Err(JiraError::UnknownStatusCategory {
            key,
            category: fields.status.status_category.key,
        });
    };
    let url = format!("{site}/browse/{key}");
    let assignee = fields.assignee.map(|user| user.account_id);
    let not_mine = me.is_some_and(|me| assignee.as_deref() != Some(me));
    let files = Files::new(attachments(site, fields.attachment.as_deref()), by_media_id);
    let discussion = discussion(
        &url,
        &fields.description,
        fields.comment.unwrap_or_default(),
        me.or(assignee.as_deref()),
        files,
    );
    let relations = relations(
        site,
        fields.parent,
        fields.subtasks.unwrap_or_default(),
        fields.issuelinks.unwrap_or_default(),
    );
    Ok(Ticket {
        url,
        key,
        summary: fields.summary,
        status: fields.status.name,
        category,
        updated_at: fields.updated,
        discussion,
        relations,
        not_mine,
        unavailable: None,
    })
}

/// The parent, sub-tasks, and links of a ticket, skipping and logging any
/// entry that is malformed.
fn relations(
    site: &str,
    parent: Option<Box<RawValue>>,
    subtasks: Vec<Box<RawValue>>,
    issuelinks: Vec<Box<RawValue>>,
) -> Relations {
    let skip = |relation: &'static str| {
        warn!(relation = %relation, "Skipping a malformed Jira relation");
    };
    let related_from = |raw: &RawValue, relation| {
        let related = serde_json::from_str::<LinkedIssue>(raw.get())
            .ok()
            .and_then(|issue| related(site, issue));
        if related.is_none() {
            skip(relation);
        }
        related
    };
    let parent = parent
        .filter(|raw| raw.get() != "null")
        .and_then(|raw| related_from(&raw, "parent"));
    let children = subtasks
        .into_iter()
        .filter_map(|raw| related_from(&raw, "sub-task"))
        .collect();
    let links = issuelinks
        .into_iter()
        .filter_map(|raw| {
            let parsed = serde_json::from_str::<IssueLink>(raw.get())
                .ok()
                .and_then(|link| ticket_link(site, link));
            if parsed.is_none() {
                skip("link");
            }
            parsed
        })
        .collect();
    Relations {
        parent,
        children,
        links,
    }
}

fn related(site: &str, issue: LinkedIssue) -> Option<RelatedTicket> {
    let key = TicketKey::parse(&issue.key)?;
    let fields = issue.fields.unwrap_or_default();
    let status = fields.status;
    Some(RelatedTicket {
        url: format!("{site}/browse/{key}"),
        key,
        summary: fields.summary.unwrap_or_default(),
        category: status
            .as_ref()
            .and_then(|status| status.status_category.as_ref())
            .and_then(|status_category| category(&status_category.key)),
        status: status.and_then(|status| status.name).unwrap_or_default(),
    })
}

/// `None` unless exactly one side names a valid ticket.
fn ticket_link(site: &str, link: IssueLink) -> Option<TicketLink> {
    let (direction, other) = match (link.inward_issue, link.outward_issue) {
        (Some(other), None) => (LinkDirection::Inward, other),
        (None, Some(other)) => (LinkDirection::Outward, other),
        _ => return None,
    };
    Some(TicketLink {
        id: link.id,
        kind: link.kind.into(),
        direction,
        other: related(site, other)?,
    })
}

/// The comments the panel shows: the latest [`COMMENTS_SHOWN`]
pub(super) fn shown(comments: &[Comment]) -> &[Comment] {
    comments
        .get(comments.len().saturating_sub(COMMENTS_SHOWN)..)
        .unwrap_or_default()
}

/// The description and the latest comments of the ticket at `url`, with the
/// attachments from `files` that they show. `me` is the user's account id.
pub(super) fn discussion(
    url: &str,
    description: &Value,
    page: CommentPage,
    me: Option<&str>,
    files: Files,
) -> Discussion {
    let CommentPage { comments, total } = page;
    let skip = comments.len().saturating_sub(COMMENTS_SHOWN);
    let description = adf::to_mrkdwn(description, &files);
    let comments = comments
        .into_iter()
        .skip(skip)
        .map(|comment| {
            let (id, name) = comment.author.map_or_else(
                || (String::new(), "Someone".to_owned()),
                |user| (user.account_id, user.display_name),
            );
            let from_me = me.is_some_and(|me| me == id);
            Message {
                from_me,
                author: Person { id, name },
                text: adf::to_mrkdwn(&comment.body, &files),
                at: comment.created,
                url: Some(format!("{url}?focusedCommentId={}", comment.id)),
                mentions_me: !from_me && me.is_some_and(|me| adf::mentions(&comment.body, me)),
            }
        })
        .collect::<Vec<_>>();
    // Jira may return fewer comments than `total`; both shortfalls are earlier ones.
    let earlier = total
        .max(skip.saturating_add(comments.len()))
        .saturating_sub(comments.len());
    Discussion {
        description,
        comments,
        earlier,
        attachments: files.into_used(),
    }
}

/// Jira's three status category keys. Status names vary per workflow, but
/// every status belongs to one of these.
fn category(key: &str) -> Option<StatusCategory> {
    match key {
        "new" => Some(StatusCategory::ToDo),
        "indeterminate" => Some(StatusCategory::InProgress),
        "done" => Some(StatusCategory::Done),
        _ => None,
    }
}
