//! Types shared by the sources, the engine, the store, and the UI.
//!
//! A [`Thread`] gathers everything about one piece of work: a Jira ticket with
//! the pull requests and Slack threads linked to it, or a pull request with
//! its Slack discussions. Slack questions and notes can also form standalone
//! threads. Each context says whose [`Turn`] it is, and the engine derives
//! the thread's [`ThreadState`] from those turns and the user's [`Mark`], if any.
//!
//! Every type here crosses the client/server boundary in server functions, so
//! all of them are serializable.

mod context;
mod pull_request;
mod reviewer;
mod thread;
mod ticket;

pub(crate) use crate::domain::pull_request::pull_request_url;
pub use crate::domain::{
    context::{
        Awaited, AwaitedKind, ChannelKind, Context, ContextMark, ContextStatus, Note, Placed,
        Placement, ReadMark, ReadState, SlackThread, ThreadContext,
    },
    pull_request::{Checks, PrRole, PrState, PullRequest, ReviewDecision, Staging},
    reviewer::{ReviewState, Reviewer, ReviewerChange, ReviewerOptions},
    thread::{Action, Mark, Thread, ThreadState, Wait, Waiting},
    ticket::{
        Attachment, Discussion, LinkDirection, LinkType, NewRelation, RELATES, RelatedTicket,
        Relations, StatusCategory, Ticket, TicketLink,
    },
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::{borrow::Borrow, fmt, ops::Not};

/// Jira issue key, such as `OPS-4712`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TicketKey(String);

impl TicketKey {
    /// Whether `prefix` is a valid uppercase Jira project prefix: an ASCII
    /// uppercase letter followed by zero or more ASCII uppercase letters or
    /// digits.
    #[must_use]
    pub fn is_valid_project(prefix: &str) -> bool {
        let mut bytes = prefix.bytes();
        bytes.next().is_some_and(|b| b.is_ascii_uppercase())
            && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    }

    /// Parses a whole key: an uppercase project prefix, a dash, and a number.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (project, number) = text.split_once('-')?;
        let number_is_valid = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
        (Self::is_valid_project(project) && number_is_valid).then(|| Self(text.to_owned()))
    }

    /// Finds the first `(project, number)` of one of `projects` in free text,
    /// ignoring case, without allocating.
    #[must_use]
    pub(crate) fn find_in_parts<'a, 'p>(
        text: &'a str,
        projects: &[&'p str],
    ) -> Option<(&'p str, &'a str)> {
        if projects.is_empty() || !text.contains('-') {
            return None;
        }
        for word in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-') {
            if !word.contains('-') {
                continue;
            }
            let mut parts = word.split('-');
            let Some(mut prev) = parts.next() else {
                continue;
            };
            for number in parts {
                if !number.is_empty()
                    && number.bytes().all(|byte| byte.is_ascii_digit())
                    && let Some(&project) = projects
                        .iter()
                        .find(|candidate| candidate.eq_ignore_ascii_case(prev))
                {
                    let mut bytes = project.bytes();
                    let valid_project = bytes.next().is_some_and(|byte| byte.is_ascii_alphabetic())
                        && bytes.all(|byte| byte.is_ascii_alphanumeric());
                    if valid_project {
                        return Some((project, number));
                    }
                }
                prev = number;
            }
        }
        None
    }

    /// Finds the first key of one of `projects` in free text, ignoring case,
    /// so that branch names such as `feature/ops-4712-login-redirect` match.
    ///
    /// Only the given project prefixes count, because text like `utf-8` has
    /// the same shape as a key.
    #[must_use]
    pub fn find_in(text: &str, projects: &[&str]) -> Option<Self> {
        let (project, number) = Self::find_in_parts(text, projects)?;
        let mut key =
            String::with_capacity(project.len().saturating_add(1).saturating_add(number.len()));
        for byte in project.bytes() {
            key.push(char::from(byte.to_ascii_uppercase()));
        }
        key.push('-');
        key.push_str(number);
        Some(Self(key))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TicketKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Stable identifier of a thread. The store keys marks and notes by it, so the
/// format of each constructor must not change once data exists.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ThreadId(String);

impl ThreadId {
    /// The thread of a Jira ticket and everything that mentions its key.
    #[must_use]
    pub fn for_ticket(key: &TicketKey) -> Self {
        Self(format!("ticket:{key}"))
    }

    /// The thread of a pull request that mentions no ticket.
    #[must_use]
    pub fn for_pull_request(repo: &str, number: u64) -> Self {
        Self(format!("pr:{repo}#{number}"))
    }

    /// The key of a pull request shared for review, for
    /// [`crate::engine::Input::shared_for_review`]. GitHub ignores case in
    /// repository names and Slack keeps the case someone posted, so the key
    /// ignores it too.
    #[must_use]
    pub fn for_shared_pull_request(repo: &str, number: u64) -> Self {
        let mut id = format!("pr:{repo}#{number}");
        id.make_ascii_lowercase();
        Self(id)
    }

    /// The thread of a Slack conversation without a linked ticket or pull request.
    #[must_use]
    pub fn for_slack_thread(channel_id: &str, thread_ts: &str) -> Self {
        Self(format!("slack:{channel_id}/{thread_ts}"))
    }

    /// The thread of a note that is not attached to any other thread.
    #[must_use]
    pub fn for_note(note: &NoteId) -> Self {
        Self(format!("note:{}", note.0))
    }

    /// Rebuilds an id read back from storage.
    #[must_use]
    pub const fn from_stored(id: String) -> Self {
        Self(id)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for ThreadId {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ThreadId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Identifier of a hand-written note.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct NoteId(pub String);

/// Whose move it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Turn {
    /// The user owes something: a reply, a review, a fix, or a status change.
    Mine,
    /// An ask the user has not taken up yet: a ticket not started, a Slack
    /// thread they have not answered, or a review request.
    New,
    /// Someone else owes the next move.
    Theirs,
    /// Nothing is left to do.
    Done,
}

/// Someone on the other end of a context, as the source names them.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Person {
    /// Source-specific id: a GitHub login, Jira account id, or Slack user id.
    pub id: String,
    pub name: String,
}

/// One message in a Slack thread, a review comment on a pull request, or a
/// comment on a Jira ticket. `text` is Slack mrkdwn; see [`crate::mrkdwn`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub author: Person,
    #[serde(default, skip_serializing_if = "Not::not")]
    pub from_me: bool,
    pub text: String,
    pub at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Someone else mentioned the user by name in it, as the source marks
    /// mentions. Mentions of a group, `@here`, or `@channel` do not count.
    #[serde(default, skip_serializing_if = "Not::not")]
    pub mentions_me: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
pub(super) const fn is_zero(value: &usize) -> bool {
    *value == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_none, assert_some_eq};
    use rstest::rstest;

    #[rstest]
    #[case::plain("OPS-4712")]
    #[case::digit_in_project("SE2-1")]
    fn ticket_key_parses_whole_keys(#[case] text: &str) {
        assert_some_eq!(
            TicketKey::parse(text).map(|key| key.to_string()),
            text.to_owned()
        );
    }

    #[rstest]
    #[case::lowercase("ops-4712")]
    #[case::missing_number("OPS-")]
    #[case::missing_project("-4712")]
    #[case::letter_in_number("OPS-47a")]
    #[case::digit_first("2OPS-1")]
    #[case::missing_dash("OPS4712")]
    fn ticket_key_rejects_malformed_keys(#[case] text: &str) {
        assert_none!(TicketKey::parse(text));
    }

    #[rstest]
    #[case::branch_name("feature/ops-4712-login-redirect", "OPS-4712")]
    #[case::pr_title("OPS-4491: Fix the login redirect", "OPS-4491")]
    #[case::first_of_several("first ops-1 then OPS-2", "OPS-1")]
    fn ticket_key_is_found_in_text(#[case] text: &str, #[case] expected: &str) {
        assert_some_eq!(
            TicketKey::find_in(text, &["OPS"]).map(|key| key.to_string()),
            expected.to_owned()
        );
    }

    #[rstest]
    #[case::same_shape_as_a_key("build/utf-8 fix")]
    #[case::other_project("ABC-123 is another project")]
    #[case::no_number_or_no_dash("sef-abc and sef 12")]
    fn ticket_key_is_not_found_in_text(#[case] text: &str) {
        assert_none!(TicketKey::find_in(text, &["OPS"]));
    }
}
