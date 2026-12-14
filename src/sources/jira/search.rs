//! The enhanced JQL search (`/rest/api/3/search/jql`), which replaced the
//! deprecated `/rest/api/3/search`. It pages with an opaque `nextPageToken`
//! instead of `startAt`, and returns only issue ids unless `fields` names more.

use crate::{
    domain::{Discussion, Message, Person, StatusCategory, Ticket, TicketKey},
    sources::jira::{JiraError, adf},
};
use dioxus::logger::tracing::warn;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SEARCH_PATH: &str = "/rest/api/3/search/jql";

/// The issue fields [`ticket`] reads. Every issue the search returns is
/// assigned to the user, so the assignee tells their own comments apart.
const FIELDS: [&str; 6] = [
    "summary",
    "status",
    "updated",
    "description",
    "comment",
    "assignee",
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

/// Body of `POST /rest/api/3/search/jql`. The first page has no token.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchRequest<'a> {
    jql: &'a str,
    fields: [&'static str; 6],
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
    issues: Vec<Value>,
    next_page_token: Option<String>,
    is_last: Option<bool>,
}

impl SearchPage {
    /// The token for the following page. Jira omits the token on the last
    /// page and also sets `isLast`, so either one ends the search.
    pub fn next_page_token(&self) -> Option<&str> {
        if self.is_last == Some(true) {
            return None;
        }
        self.next_page_token.as_deref()
    }

    /// Converts valid issues to tickets and warns about skipped issues
    pub fn into_tickets(self, site: &str) -> impl Iterator<Item = Ticket> {
        self.issues.into_iter().filter_map(move |issue| {
            let result = Issue::deserialize(&issue)
                .map_err(JiraError::Decode)
                .and_then(|issue| ticket(site, issue));
            match result {
                Ok(ticket) => Some(ticket),
                Err(error) => {
                    let issue_key = issue.get("key").and_then(Value::as_str);
                    warn!(issue_key, ?error, "Skipping malformed Jira issue");
                    None
                }
            }
        })
    }
}

#[derive(Debug, Deserialize)]
struct Issue {
    key: String,
    fields: IssueFields,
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

/// Maps a search result to a ticket. `site` is the base URL without a
/// trailing slash, used to build the ticket's browser link.
fn ticket(site: &str, issue: Issue) -> Result<Ticket, JiraError> {
    let Issue { key, fields } = issue;
    let key = TicketKey::parse(&key).ok_or(JiraError::InvalidTicketKey(key))?;
    let Some(category) = category(&fields.status.status_category.key) else {
        return Err(JiraError::UnknownStatusCategory {
            key,
            category: fields.status.status_category.key,
        });
    };
    let url = format!("{site}/browse/{key}");
    let me = fields.assignee.map(|user| user.account_id);
    let discussion = discussion(
        &url,
        &fields.description,
        fields.comment.unwrap_or_default(),
        me.as_deref(),
    );
    Ok(Ticket {
        url,
        key,
        summary: fields.summary,
        status: fields.status.name,
        category,
        updated_at: fields.updated,
        discussion,
    })
}

/// The description and the latest comments of the ticket at `url`. `me` is
/// the user's account id.
fn discussion(url: &str, description: &Value, page: CommentPage, me: Option<&str>) -> Discussion {
    let CommentPage { comments, total } = page;
    let skip = comments.len().saturating_sub(COMMENTS_SHOWN);
    let comments: Vec<Message> = comments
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
                text: adf::to_mrkdwn(&comment.body),
                at: comment.created,
                url: Some(format!("{url}?focusedCommentId={}", comment.id)),
                mentions_me: !from_me && me.is_some_and(|me| adf::mentions(&comment.body, me)),
            }
        })
        .collect();
    // Jira may return fewer comments than `total`; both shortfalls are earlier ones.
    let earlier = total
        .max(skip.saturating_add(comments.len()))
        .saturating_sub(comments.len());
    Discussion {
        description: adf::to_mrkdwn(description),
        comments,
        earlier,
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
        let tickets: Vec<Ticket> = page.into_tickets(SITE).collect();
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
                    },
                },
                Ticket {
                    key: TicketKey::parse("DEMO-57").unwrap(),
                    summary: "Rename the billing settings page".to_owned(),
                    status: "To Do".to_owned(),
                    category: StatusCategory::ToDo,
                    url: "https://your-domain.atlassian.net/browse/DEMO-57".to_owned(),
                    updated_at: "2026-12-08T07:30:00Z".parse().unwrap(),
                    discussion: crate::domain::Discussion::default(),
                },
            ]
        );
    }

    #[test]
    fn done_issues_keep_their_status_name() {
        let page: SearchPage = serde_json::from_str(PAGE_2).unwrap();
        let ticket = assert_some!(page.into_tickets(SITE).next());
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
            ticket(SITE, issue("DEMO-1", "undefined")),
            Err(JiraError::UnknownStatusCategory { category, .. }) if category == "undefined"
        );
    }

    #[test]
    fn keys_that_are_not_ticket_keys_are_rejected() {
        assert_matches!(
            ticket(SITE, issue("DEMO_OPS-1", "new")),
            Err(JiraError::InvalidTicketKey(key)) if key == "DEMO_OPS-1"
        );
    }
}
