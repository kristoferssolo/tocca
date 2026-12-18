//! The enhanced JQL search (`/rest/api/3/search/jql`), which replaced the
//! deprecated `/rest/api/3/search`. It pages with an opaque `nextPageToken`
//! instead of `startAt`, and returns only issue ids unless `fields` names more.

mod map;
mod model;
#[cfg(test)]
mod tests;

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

/// What kind of JSON problem `error` is, without the value it quotes
fn json_problem(error: &serde_json::Error) -> &'static str {
    match error.classify() {
        serde_json::error::Category::Io => "io",
        serde_json::error::Category::Syntax => "syntax",
        serde_json::error::Category::Data => "data",
        serde_json::error::Category::Eof => "eof",
    }
}
