//! The enhanced JQL search (`/rest/api/3/search/jql`), which replaced the
//! deprecated `/rest/api/3/search`. It pages with an opaque `nextPageToken`
//! instead of `startAt`, and returns only issue ids unless `fields` names more.

mod map;
mod model;

#[cfg(test)]
use crate::domain::Ticket;
use crate::domain::TicketKey;
pub use crate::sources::jira::search::{
    map::{ticket, unavailable},
    model::{Issue, IssueLinkType, Myself},
};
use dioxus::logger::tracing::warn;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
#[cfg(test)]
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

const FIELDS_CSV: &str =
    "summary,status,updated,description,comment,assignee,parent,subtasks,issuelinks,attachment";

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
    format!("/rest/api/3/issue/{key}?fields={FIELDS_CSV}")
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

/// What kind of JSON problem `error` is, without the value it quotes
fn json_problem(error: &serde_json::Error) -> &'static str {
    match error.classify() {
        serde_json::error::Category::Io => "io",
        serde_json::error::Category::Syntax => "syntax",
        serde_json::error::Category::Data => "data",
        serde_json::error::Category::Eof => "eof",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{
            Discussion, LinkDirection, LinkType, Message, Person, RelatedTicket, Relations,
            StatusCategory, TicketLink,
        },
        sources::jira::{
            adf::Files,
            search::{
                map::{COMMENTS_SHOWN, discussion},
                model::CommentPage,
            },
        },
    };
    use rstest::rstest;
    use serde_json::{Value, json};

    const SITE: &str = "https://your-domain.atlassian.net";
    const PAGE_1: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/jira/search_page_1.json"
    ));
    const PAGE_2: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/jira/search_page_2.json"
    ));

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

    #[test]
    fn null_relations_deserialize_as_none() {
        assert_eq!(
            with_relations(json!({ "parent": null, "subtasks": null, "issuelinks": null })),
            Relations::default()
        );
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
