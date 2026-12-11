//! The enhanced JQL search (`/rest/api/3/search/jql`), which replaced the
//! deprecated `/rest/api/3/search`. It pages with an opaque `nextPageToken`
//! instead of `startAt`, and returns only issue ids unless `fields` names more.

use dioxus::logger::tracing::warn;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    domain::{StatusCategory, Ticket, TicketKey},
    sources::jira::JiraError,
};

pub const SEARCH_PATH: &str = "/rest/api/3/search/jql";

/// The issue fields [`ticket`] reads.
const FIELDS: [&str; 3] = ["summary", "status", "updated"];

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
    fields: [&'static str; 3],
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
    Ok(Ticket {
        url: format!("{site}/browse/{key}"),
        key,
        summary: fields.summary,
        status: fields.status.name,
        category,
        updated_at: fields.updated,
    })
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
    use std::assert_matches;

    use claims::assert_some;
    use rstest::rstest;
    use serde_json::json;

    use super::*;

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
                },
                Ticket {
                    key: TicketKey::parse("DEMO-57").unwrap(),
                    summary: "Rename the billing settings page".to_owned(),
                    status: "To Do".to_owned(),
                    category: StatusCategory::ToDo,
                    url: "https://your-domain.atlassian.net/browse/DEMO-57".to_owned(),
                    updated_at: "2026-12-08T07:30:00Z".parse().unwrap(),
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
