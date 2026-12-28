//! Case-insensitive search across work items.

use crate::domain::{Context, Message, Thread};

/// A normalized search query that can be matched against many threads without
/// re-lowercasing the query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    needle: String,
    ascii: bool,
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
        Some(Self { needle, ascii })
    }

    fn contains(&self, text: &str) -> bool {
        contains_ci(text, &self.needle, self.ascii)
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
                        found(&format!("#{}", pr.number))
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

/// Whether `text` contains the lowercase `needle`, ignoring case. The needle
/// must not be empty, as `windows` panics on a length of zero.
pub(super) fn contains_ci(text: &str, needle: &str, ascii: bool) -> bool {
    if ascii {
        text.as_bytes()
            .windows(needle.len())
            .any(|part| part.eq_ignore_ascii_case(needle.as_bytes()))
    } else if text.is_ascii() {
        false
    } else {
        text.to_lowercase().contains(needle)
    }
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
        let thread = fixture("Payment holds API");
        let found = SearchQuery::new(query).is_none_or(|query| query.matches(&thread));
        assert_eq!(found, expected);
    }
}
