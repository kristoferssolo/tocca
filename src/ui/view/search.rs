//! Case-insensitive search across work items.

use crate::domain::{Context, Message, Thread};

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
        if self.ascii {
            contains_ascii_ci(text.as_bytes(), self.needle.as_bytes())
        } else {
            text.to_lowercase().contains(&self.needle)
        }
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
                        (self.may_match_pr_number && found(&format!("#{}", pr.number)))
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

pub(super) fn contains_ascii_ci(text: &[u8], needle: &[u8]) -> bool {
    let Some((&first, rest)) = needle.split_first() else {
        return true;
    };
    let upper = first.to_ascii_uppercase();
    text.windows(needle.len()).any(|window| {
        window.split_first().is_some_and(|(&byte, tail)| {
            (byte == first || byte == upper) && tail.eq_ignore_ascii_case(rest)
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
    #[case::review_comment_author("Rihards", true)]
    #[case::message_text("sek accounts", true)]
    #[case::channel("proj-payments", true)]
    #[case::blank("  ", true)]
    #[case::elsewhere("KYC", false)]
    fn search_matches_titles_keys_people_and_text(#[case] query: &str, #[case] expected: bool) {
        assert_eq!(matches(&fixture("Payment holds API"), query), expected);
    }
}
