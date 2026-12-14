//! The enhanced JQL search (`/rest/api/3/search/jql`), which replaced the
//! deprecated `/rest/api/3/search`. It pages with an opaque `nextPageToken`
//! instead of `startAt`, and returns only issue ids unless `fields` names more.

use crate::{
    domain::{
        Attachment, Discussion, LinkDirection, LinkType, Message, Person, RelatedTicket, Relations,
        StatusCategory, Ticket, TicketKey, TicketLink,
    },
    sources::jira::{
        JiraError,
        adf::{self, Files},
    },
};
use dioxus::logger::tracing::warn;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};
use std::collections::HashMap;

pub const SEARCH_PATH: &str = "/rest/api/3/search/jql";

/// The issue fields [`ticket`] reads. `assignee` tells whether a ticket is
/// the user's. `parent`, `subtasks`, and `issuelinks` carry the related
/// tickets' key, summary, and status, so they need no requests of their own.
/// `attachment` lists the files that media in the description and comments
/// show.
pub const FIELDS: [&str; 10] = [
    "summary",
    "status",
    "updated",
    "description",
    "comment",
    "assignee",
    "parent",
    "subtasks",
    "issuelinks",
    "attachment",
];

/// How many of a ticket's latest comments the panel shows
const COMMENTS_SHOWN: usize = 10;

/// Jira may return fewer per page when many fields are requested.
const PAGE_SIZE: u32 = 100;

/// Issues assigned to the account that are not done, or that moved to a done
/// status within the last `done_within_days` days, most recently updated
/// first.
pub fn assigned_jql(done_within_days: u32) -> String {
    format!(
        "assignee = currentUser() AND (statusCategory != Done OR \
         statusCategoryChangedDate >= -{done_within_days}d) ORDER BY updated DESC"
    )
}

/// The issues `keys`. Ticket keys hold only letters, digits, and one dash,
/// so they need no quoting.
pub fn keys_jql(keys: &[TicketKey]) -> String {
    let mut jql = "key in (".to_owned();
    for (index, key) in keys.iter().enumerate() {
        if index > 0 {
            jql.push_str(", ");
        }
        jql.push_str(key.as_str());
    }
    jql.push(')');
    jql
}

/// Path of `GET /rest/api/3/issue/{key}` with the fields [`ticket`] reads
pub fn issue_path(key: &TicketKey) -> String {
    format!("/rest/api/3/issue/{key}?fields={}", FIELDS.join(","))
}

/// Body of `POST /rest/api/3/search/jql`. The first page has no token.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchRequest<'a> {
    jql: &'a str,
    fields: [&'static str; FIELDS.len()],
    max_results: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_page_token: Option<&'a str>,
}

impl<'a> SearchRequest<'a> {
    pub const fn new(jql: &'a str, next_page_token: Option<&'a str>) -> Self {
        Self {
            jql,
            fields: FIELDS,
            max_results: PAGE_SIZE,
            next_page_token,
        }
    }
}

/// One page of search results (`SearchAndReconcileResults`).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchPage {
    // Decode each entry separately so a malformed issue cannot hide its page
    #[serde(default)]
    issues: Vec<Box<RawValue>>,
    next_page_token: Option<String>,
    is_last: Option<bool>,
}

impl SearchPage {
    /// Number of raw issue entries in this page.
    pub const fn issue_count(&self) -> usize {
        self.issues.len()
    }

    /// The token for the following page. Jira omits the token on the last
    /// page and also sets `isLast`, so either one ends the search.
    pub fn next_page_token(&self) -> Option<&str> {
        if self.is_last == Some(true) {
            return None;
        }
        self.next_page_token.as_deref()
    }

    /// The issues that decode, warning about the others
    pub fn into_issues(self) -> impl Iterator<Item = Issue> {
        self.issues
            .into_iter()
            .filter_map(|raw| match serde_json::from_str::<Issue>(raw.get()) {
                Ok(issue) => Some(issue),
                Err(error) => {
                    // The error quotes the value it could not read
                    warn!(
                        problem = %json_problem(&error),
                        "Skipping a malformed Jira issue"
                    );
                    None
                }
            })
    }

    /// Converts valid issues to tickets and warns about skipped issues,
    /// matching media to attachments by name only. `me` is the user's
    /// account id, or `None` when every issue is assigned to the user.
    #[cfg(test)]
    pub fn into_tickets<'a>(
        self,
        site: &'a str,
        me: Option<&'a str>,
    ) -> impl Iterator<Item = Ticket> + 'a {
        self.into_issues()
            .filter_map(move |issue| ticket(site, issue, me, HashMap::new()).ok())
    }
}

#[derive(Debug, Deserialize)]
pub struct Issue {
    key: String,
    fields: IssueFields,
}

impl Issue {
    /// The attachments whose Media Services ids [`ticket`] needs: every
    /// attachment when a file shown in the description or the shown
    /// comments has no name that matches one, otherwise none.
    pub fn attachments_to_identify(&self) -> Vec<String> {
        let attachments = attachments("", self.fields.attachment.as_deref());
        if attachments.is_empty() {
            return Vec::new();
        }
        let ids = attachments.iter().map(|file| file.id.clone()).collect();
        let files = Files::new(attachments, HashMap::new());
        let comments = self
            .fields
            .comment
            .as_ref()
            .map_or(&[][..], |page| shown(&page.comments));
        let needed = files.needs_media_ids(&self.fields.description)
            || comments
                .iter()
                .any(|comment| files.needs_media_ids(&comment.body));
        if needed { ids } else { Vec::new() }
    }
}

#[derive(Debug, Deserialize)]
struct IssueFields {
    summary: String,
    status: Status,
    updated: Timestamp,
    /// An ADF document, or null when the ticket has none
    #[serde(default)]
    description: Value,
    #[serde(default)]
    comment: Option<CommentPage>,
    assignee: Option<User>,
    // Related tickets are decoded one by one, so a malformed one cannot hide
    // the ticket
    #[serde(default)]
    parent: Option<Box<RawValue>>,
    #[serde(default)]
    subtasks: Option<Vec<Box<RawValue>>>,
    #[serde(default)]
    issuelinks: Option<Vec<Box<RawValue>>>,
    #[serde(default)]
    attachment: Option<Vec<Box<RawValue>>>,
}

/// One entry of `attachment` (`AttachmentJsonBean`)
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AttachmentEntry {
    id: String,
    filename: String,
    #[serde(default)]
    mime_type: String,
    #[serde(default)]
    size: u64,
}

/// An issue's attachments on `site`, skipping and logging malformed ones. An id must be a decimal number, since it becomes part of a path.
fn attachments(site: &str, entries: Option<&[Box<RawValue>]>) -> Vec<Attachment> {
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

/// Another issue as `parent`, `subtasks`, and `issuelinks` show it
/// (`LinkedIssue`). Jira may leave out any of its fields.
#[derive(Debug, Deserialize)]
struct LinkedIssue {
    key: String,
    #[serde(default)]
    fields: Option<LinkedFields>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinkedFields {
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    status: Option<LinkedStatus>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinkedStatus {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    status_category: Option<StatusCategoryRef>,
}

/// One entry of `issuelinks` (`IssueLink`). Within an issue, exactly one of
/// `inwardIssue` and `outwardIssue` is set: the other issue, which the
/// issue relates to in the link type's wording for that side.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IssueLink {
    id: String,
    #[serde(rename = "type")]
    kind: IssueLinkType,
    inward_issue: Option<LinkedIssue>,
    outward_issue: Option<LinkedIssue>,
}

/// `IssueLinkType`, also what `GET /rest/api/3/issueLinkType` lists
#[derive(Debug, Deserialize)]
pub struct IssueLinkType {
    #[serde(default)]
    name: String,
    #[serde(default)]
    inward: String,
    #[serde(default)]
    outward: String,
}

impl From<IssueLinkType> for LinkType {
    fn from(kind: IssueLinkType) -> Self {
        Self {
            name: kind.name,
            inward: kind.inward,
            outward: kind.outward,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct CommentPage {
    #[serde(default)]
    comments: Vec<Comment>,
    /// Every comment on the ticket, which can be more than `comments` holds
    #[serde(default)]
    total: usize,
}

#[derive(Debug, Deserialize)]
struct Comment {
    id: String,
    /// Absent for some deleted or anonymous accounts
    author: Option<User>,
    #[serde(default)]
    body: Value,
    created: Timestamp,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct User {
    account_id: String,
    display_name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    name: String,
    status_category: StatusCategoryRef,
}

#[derive(Debug, Deserialize)]
struct StatusCategoryRef {
    key: String,
}

/// The account Jira signed in as (`GET /rest/api/3/myself`)
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Myself {
    pub account_id: String,
    #[serde(default)]
    pub display_name: Option<String>,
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

/// What kind of JSON problem `error` is, without the value it quotes
fn json_problem(error: &serde_json::Error) -> &'static str {
    match error.classify() {
        serde_json::error::Category::Io => "io",
        serde_json::error::Category::Syntax => "syntax",
        serde_json::error::Category::Data => "data",
        serde_json::error::Category::Eof => "eof",
    }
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
fn shown(comments: &[Comment]) -> &[Comment] {
    comments
        .get(comments.len().saturating_sub(COMMENTS_SHOWN)..)
        .unwrap_or_default()
}

/// The description and the latest comments of the ticket at `url`, with the
/// attachments from `files` that they show. `me` is the user's account id.
fn discussion(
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

#[cfg(test)]
mod tests {
    use super::*;
    use claims::assert_some;
    use rstest::rstest;
    use serde_json::json;
    use std::assert_matches;

    const SITE: &str = "https://your-domain.atlassian.net";
    const PAGE_1: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/jira/search_page_1.json"
    ));
    const PAGE_2: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/jira/search_page_2.json"
    ));

    fn issue(key: &str, category: &str) -> Issue {
        serde_json::from_value(json!({
            "key": key,
            "fields": {
                "summary": "Anything",
                "status": { "name": "Anything", "statusCategory": { "key": category } },
                "updated": "2026-12-01T12:00:00.000+0000",
            },
        }))
        .unwrap()
    }

    fn comment(
        id: &str,
        name: &str,
        from_me: bool,
        text: &str,
        at: &str,
        comment_id: &str,
    ) -> Message {
        Message {
            author: Person {
                id: id.to_owned(),
                name: name.to_owned(),
            },
            from_me,
            text: text.to_owned(),
            at: at.parse().unwrap(),
            url: Some(format!(
                "https://your-domain.atlassian.net/browse/DEMO-42?focusedCommentId={comment_id}"
            )),
            mentions_me: false,
        }
    }

    #[rstest]
    #[case::all_returned(3, 3, 3, 0)]
    #[case::more_than_shown(14, 14, COMMENTS_SHOWN, 4)]
    #[case::fewer_returned_than_total(5, 30, 5, 25)]
    fn shows_the_latest_comments_and_counts_the_rest(
        #[case] returned: usize,
        #[case] total: usize,
        #[case] shown: usize,
        #[case] earlier: usize,
    ) {
        let comments = (0..returned)
            .map(|index| {
                serde_json::from_value(json!({
                    "id": index.to_string(),
                    "author": { "accountId": "557058:pat", "displayName": "Pat Example" },
                    "body": { "type": "doc", "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": index.to_string() }] }] },
                    "created": "2026-12-08T09:00:00.000+0000",
                }))
                .unwrap()
            })
            .collect();
        let page = CommentPage { comments, total };
        let discussion = discussion(
            "https://example.test/browse/DEMO-1",
            &Value::Null,
            page,
            None,
            Files::default(),
        );
        assert_eq!(
            (discussion.comments.len(), discussion.earlier),
            (shown, earlier)
        );
        assert_eq!(
            discussion
                .comments
                .last()
                .map(|comment| comment.text.as_str()),
            returned
                .checked_sub(1)
                .map(|last| last.to_string())
                .as_deref()
        );
    }

    #[test]
    fn issues_map_to_tickets() {
        let page: SearchPage = serde_json::from_str(PAGE_1).unwrap();
        let tickets = page.into_tickets(SITE, None).collect::<Vec<_>>();
        assert_eq!(
            tickets,
            [
                Ticket {
                    key: TicketKey::parse("DEMO-42").unwrap(),
                    summary: "Export invoices as CSV".to_owned(),
                    status: "In Progress".to_owned(),
                    category: StatusCategory::InProgress,
                    url: "https://your-domain.atlassian.net/browse/DEMO-42".to_owned(),
                    updated_at: "2026-12-09T14:05:31Z".parse().unwrap(),
                    discussion: Discussion {
                        description: "Finance needs a *monthly* export.".to_owned(),
                        comments: vec![
                            comment(
                                "557058:pat",
                                "Pat Example",
                                false,
                                "Which columns?",
                                "2026-12-08T09:00:00Z",
                                "10100"
                            ),
                            comment(
                                "557058:me",
                                "Robin Example",
                                true,
                                "Date, amount &amp; payer.",
                                "2026-12-08T10:30:00Z",
                                "10101"
                            ),
                        ],
                        earlier: 0,
                        attachments: Vec::new(),
                    },
                    relations: Relations::default(),
                    not_mine: false,
                    unavailable: None,
                },
                Ticket {
                    key: TicketKey::parse("DEMO-57").unwrap(),
                    summary: "Rename the billing settings page".to_owned(),
                    status: "To Do".to_owned(),
                    category: StatusCategory::ToDo,
                    url: "https://your-domain.atlassian.net/browse/DEMO-57".to_owned(),
                    updated_at: "2026-12-08T07:30:00Z".parse().unwrap(),
                    discussion: Discussion::default(),
                    relations: Relations::default(),
                    not_mine: false,
                    unavailable: None,
                },
            ]
        );
    }

    #[test]
    fn done_issues_keep_their_status_name() {
        let page: SearchPage = serde_json::from_str(PAGE_2).unwrap();
        let ticket = assert_some!(page.into_tickets(SITE, None).next());
        assert_eq!(ticket.status, "Done");
        assert_eq!(ticket.category, StatusCategory::Done);
    }

    #[rstest]
    #[case::more_pages(PAGE_1, Some("CAEaAggD"))]
    #[case::last_page(PAGE_2, None)]
    #[case::last_page_with_a_stale_token(
        r#"{ "issues": [], "isLast": true, "nextPageToken": "stale" }"#,
        None
    )]
    #[case::no_token_without_is_last(r#"{ "issues": [] }"#, None)]
    fn paging_stops_on_the_last_page(#[case] body: &str, #[case] token: Option<&str>) {
        let page: SearchPage = serde_json::from_str(body).unwrap();
        assert_eq!(page.next_page_token(), token);
    }

    #[test]
    fn unknown_status_categories_are_rejected() {
        assert_matches!(
            ticket(SITE, issue("DEMO-1", "undefined"), None, HashMap::new()),
            Err(JiraError::UnknownStatusCategory { category, .. }) if category == "undefined"
        );
    }

    #[test]
    fn keys_that_are_not_ticket_keys_are_rejected() {
        assert_matches!(
            ticket(SITE, issue("DEMO_OPS-1", "new"), None, HashMap::new()),
            Err(JiraError::InvalidTicketKey(key)) if key == "DEMO_OPS-1"
        );
    }

    fn linked(key: &str, fields: Value) -> Value {
        let mut issue = json!({ "id": "10004", "key": key, "self": "https://example.test" });
        issue["fields"] = fields;
        issue
    }

    fn status(name: &str, category: &str) -> Value {
        json!({ "name": name, "statusCategory": { "key": category } })
    }

    fn related_ticket(
        key: &str,
        summary: &str,
        status: &str,
        category: Option<StatusCategory>,
    ) -> RelatedTicket {
        RelatedTicket {
            key: TicketKey::parse(key).unwrap(),
            summary: summary.to_owned(),
            status: status.to_owned(),
            category,
            url: format!("{SITE}/browse/{key}"),
        }
    }

    fn with_relations(relations: Value) -> Relations {
        let mut issue = json!({
            "key": "DEMO-42",
            "fields": {
                "summary": "Anything",
                "status": { "name": "Anything", "statusCategory": { "key": "indeterminate" } },
                "updated": "2026-12-01T12:00:00.000+0000",
            },
        });
        let Value::Object(relations) = relations else {
            panic!("expected the relation fields as an object");
        };
        for (field, value) in relations {
            issue["fields"][field] = value;
        }
        let issue: Issue = serde_json::from_value(issue).unwrap();
        ticket(SITE, issue, None, HashMap::new()).unwrap().relations
    }

    #[test]
    fn parent_sub_tasks_and_links_are_read_with_their_status() {
        let blocks = json!({ "id": "10000", "name": "Blocks", "inward": "is blocked by", "outward": "blocks" });
        let relations = with_relations(json!({
            "parent": linked("DEMO-1", json!({ "summary": "Billing epic", "status": status("In Progress", "indeterminate") })),
            "subtasks": [
                linked("DEMO-43", json!({ "summary": "Write the export", "status": status("Done", "done") })),
                { "id": "10005", "key": "DEMO-44" },
                linked("DEMO-45", json!({ "summary": "Odd status", "status": status("Parked", "undefined") })),
            ],
            "issuelinks": [
                { "id": "20001", "type": blocks, "inwardIssue": linked("OPS-7", json!({ "summary": "Open the firewall", "status": status("To Do", "new") })) },
                { "id": "20002", "type": blocks, "outwardIssue": linked("DEMO-50", json!({ "status": { "name": "Open" } })) },
                { "id": "20003", "type": { "name": "Relates" }, "outwardIssue": linked("DEMO-51", json!({})) },
            ],
        }));
        let blocks = LinkType {
            name: "Blocks".to_owned(),
            inward: "is blocked by".to_owned(),
            outward: "blocks".to_owned(),
        };
        assert_eq!(
            relations,
            Relations {
                parent: Some(related_ticket(
                    "DEMO-1",
                    "Billing epic",
                    "In Progress",
                    Some(StatusCategory::InProgress)
                )),
                children: vec![
                    related_ticket(
                        "DEMO-43",
                        "Write the export",
                        "Done",
                        Some(StatusCategory::Done)
                    ),
                    related_ticket("DEMO-44", "", "", None),
                    related_ticket("DEMO-45", "Odd status", "Parked", None),
                ],
                links: vec![
                    TicketLink {
                        id: "20001".to_owned(),
                        kind: blocks.clone(),
                        direction: LinkDirection::Inward,
                        other: related_ticket(
                            "OPS-7",
                            "Open the firewall",
                            "To Do",
                            Some(StatusCategory::ToDo)
                        ),
                    },
                    TicketLink {
                        id: "20002".to_owned(),
                        kind: blocks,
                        direction: LinkDirection::Outward,
                        other: related_ticket("DEMO-50", "", "Open", None),
                    },
                    TicketLink {
                        id: "20003".to_owned(),
                        kind: LinkType {
                            name: "Relates".to_owned(),
                            inward: String::new(),
                            outward: String::new(),
                        },
                        direction: LinkDirection::Outward,
                        other: related_ticket("DEMO-51", "", "", None),
                    },
                ],
            }
        );
        let labels = relations
            .links
            .iter()
            .map(TicketLink::label)
            .collect::<Vec<_>>();
        assert_eq!(labels, ["is blocked by", "blocks", "Relates"]);
    }

    #[rstest]
    #[case::absent(json!({}))]
    #[case::null(json!({ "parent": null, "subtasks": null, "issuelinks": null }))]
    #[case::empty(json!({ "subtasks": [], "issuelinks": [] }))]
    fn tickets_without_relations_have_none(#[case] fields: Value) {
        assert_eq!(with_relations(fields), Relations::default());
    }

    #[rstest]
    #[case::both_sides(json!({ "id": "1", "type": { "name": "Blocks" }, "inwardIssue": linked("OPS-1", json!({})), "outwardIssue": linked("OPS-2", json!({})) }))]
    #[case::no_side(json!({ "id": "1", "type": { "name": "Blocks" } }))]
    #[case::invalid_key(json!({ "id": "1", "type": { "name": "Blocks" }, "inwardIssue": linked("ops_1", json!({})) }))]
    #[case::no_id(json!({ "type": { "name": "Blocks" }, "inwardIssue": linked("OPS-1", json!({})) }))]
    fn malformed_links_are_skipped_without_losing_the_ticket(#[case] link: Value) {
        let relations = with_relations(json!({
            "parent": { "key": "not a key" },
            "issuelinks": [link],
        }));
        assert_eq!(relations, Relations::default());
    }

    #[test]
    fn skipped_issues_attachments_and_relations_log_none_of_their_text() {
        let (_guard, logs) = crate::logging::capture();
        let malformed = json!({ "key": "DEMO-1", "fields": "SECRET-ISSUE-MARKER" }).to_string();
        // The decode error quotes the value, which is why it is not logged
        let decode_error = serde_json::from_str::<Issue>(&malformed).unwrap_err();
        assert!(decode_error.to_string().contains("SECRET-ISSUE-MARKER"));
        let valid = json!({
            "key": "DEMO-2",
            "fields": {
                "summary": "Anything",
                "status": status("In Progress", "indeterminate"),
                "updated": "2026-12-01T12:00:00.000+0000",
                "attachment": [{ "id": "not-a-number", "filename": "SECRET-FILE-MARKER.pdf" }],
                "subtasks": [linked("not a key", json!({ "summary": "SECRET-RELATION-MARKER" }))],
            },
        });
        let page: SearchPage = serde_json::from_value(
            json!({ "issues": [serde_json::from_str::<Value>(&malformed).unwrap(), valid] }),
        )
        .unwrap();

        let tickets = page
            .into_issues()
            .map(|issue| ticket(SITE, issue, None, HashMap::new()).unwrap())
            .collect::<Vec<_>>();

        assert_eq!(tickets.len(), 1);
        assert_eq!(tickets[0].relations, Relations::default());
        for message in [
            "Skipping a malformed Jira issue",
            "Skipping a malformed Jira attachment",
            "Skipping a malformed Jira relation",
        ] {
            assert_eq!(
                logs.lines_with(message).len(),
                1,
                "{message}: {}",
                logs.text()
            );
        }
        assert!(!logs.text().contains("SECRET"), "{}", logs.text());
        assert!(!logs.text().contains("DEMO-"), "{}", logs.text());
    }
}
