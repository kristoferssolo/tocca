//! Case-insensitive search across work items.

use crate::domain::{Context, Message, Thread};
use std::io::Write;

/// A normalized search query that can be matched against many threads without
/// re-lowercasing the query or allocating per field for ASCII searches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    needle: String,
    ascii: bool,
    may_match_pr_number: bool,
}

impl SearchQuery {
    /// Returns `None` when `query` is blank.
    #[must_use]
    pub fn new(query: &str) -> Option<Self> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return None;
        }
        let needle = trimmed.to_lowercase();
        let ascii = needle.is_ascii();
        let may_match_pr_number = needle
            .as_bytes()
            .iter()
            .all(|byte| byte.is_ascii_digit() || *byte == b'#');
        Some(Self {
            needle,
            ascii,
            may_match_pr_number,
        })
    }

    fn contains(&self, text: &str) -> bool {
        contains_ci(text, &self.needle, self.ascii)
    }

    fn matches_pr_number(&self, number: u64) -> bool {
        if !self.may_match_pr_number {
            return false;
        }
        let mut buf = [0_u8; 24];
        let mut cursor = buf.as_mut_slice();
        let _ = write!(cursor, "#{number}");
        let remaining = cursor.len();
        let len = buf.len().saturating_sub(remaining);
        buf.get(..len)
            .is_some_and(|formatted| contains_ascii_ci(formatted, self.needle.as_bytes()))
    }

    /// Whether `thread` mentions this query, ignoring case, in its title,
    /// project, keys, people, or text.
    #[must_use]
    pub fn matches(&self, thread: &Thread) -> bool {
        let found = |text: &str| self.contains(text);
        let in_messages = |messages: &[Message]| {
            messages
                .iter()
                .any(|message| found(&message.author.name) || found(&message.text))
        };
        found(&thread.title)
            || thread.project.as_deref().is_some_and(found)
            || thread
                .contexts
                .iter()
                .any(|context| match &context.context {
                    Context::Ticket(ticket) => {
                        found(ticket.key.as_str())
                            || (ticket.summary != thread.title && found(&ticket.summary))
                            || found(&ticket.discussion.description)
                            || in_messages(&ticket.discussion.comments)
                    }
                    Context::PullRequest(pr) => {
                        self.matches_pr_number(pr.number)
                            || found(&pr.repo)
                            || (pr.title != thread.title && found(&pr.title))
                            || found(&pr.description)
                            || found(&pr.author.name)
                            || in_messages(&pr.unanswered)
                    }
                    Context::Slack(slack) => {
                        (thread.project.as_deref() != Some(slack.channel_name.as_str())
                            && found(&slack.channel_name))
                            || in_messages(&slack.messages)
                    }
                    Context::Note(note) => note.text != thread.title && found(&note.text),
                })
    }
}

pub(super) fn contains_ci(text: &str, needle: &str, ascii: bool) -> bool {
    if ascii {
        contains_ascii_ci(text.as_bytes(), needle.as_bytes())
    } else if text.is_ascii() {
        false
    } else {
        text.to_lowercase().contains(needle)
    }
}

fn contains_ascii_ci(text: &[u8], needle: &[u8]) -> bool {
    let Some((&first, rest)) = needle.split_first() else {
        return true;
    };
    if text.len() < needle.len() {
        return false;
    }
    let upper_first = first.to_ascii_uppercase();
    let Some((&last, middle)) = rest.split_last() else {
        return text
            .iter()
            .any(|&byte| byte == first || byte == upper_first);
    };
    let upper_last = last.to_ascii_uppercase();
    text.windows(needle.len()).any(|window| {
        window.split_first().is_some_and(|(&head, tail)| {
            (head == first || head == upper_first)
                && tail.split_last().is_some_and(|(&end, inner)| {
                    (end == last || end == upper_last) && inner.eq_ignore_ascii_case(middle)
                })
        })
    })
}

/// Whether `thread` mentions `query`, ignoring case, in its title, project,
/// keys, people, or text.
#[cfg(test)]
#[must_use]
pub fn matches(thread: &Thread, query: &str) -> bool {
    SearchQuery::new(query).is_none_or(|parsed| parsed.matches(thread))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::view::tests::fixture;
    use rstest::rstest;

    #[rstest]
    #[case::ticket_key("orb-2108", true)]
    #[case::pr_number("#214", true)]
    #[case::pr_digits("214", true)]
    #[case::review_comment_author("Rihards", true)]
    #[case::message_text("sek accounts", true)]
    #[case::channel("proj-payments", true)]
    #[case::blank("  ", true)]
    #[case::elsewhere("KYC", false)]
    fn search_matches_titles_keys_people_and_text(#[case] query: &str, #[case] expected: bool) {
        assert_eq!(matches(&fixture("Payment holds API"), query), expected);
    }
}
