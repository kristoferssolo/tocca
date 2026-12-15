use crate::domain::{Context, Thread, ThreadId, TicketKey};
use regex::{Captures, Regex, Replacer};
use std::{borrow::Borrow, collections::BTreeSet, sync::LazyLock};

// Keep the infallible redactor API. The input tests exercise this fixed expression.
#[expect(clippy::expect_used)]
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?x)
        (?P<url>(?i:\b(?:[a-z][a-z0-9+.-]*://|www\.)[^\s<>"'`|)\]]+))
        | (?P<pr>(?i:\b(?:pr|pull\ request)[\t\ ]+\#?[0-9]+\b)|(?:\b[\w./-]+)?\#[0-9]+\b)
        | (?P<key>\b(?P<project>[a-zA-Z][a-zA-Z0-9]*)-[0-9]+\b)
        "#,
    )
    .expect("the standup reference pattern must compile")
});

/// A source identifier or link kept for display alongside the draft
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum SourceReference {
    Ticket {
        key: TicketKey,
        url: String,
    },
    PullRequest {
        repo: String,
        number: u64,
        url: String,
    },
    Url(String),
    /// An identifier found in prose without a source record for it
    Mention(String),
}

/// References grouped by their inbox thread, outside the model payload
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadReference {
    pub thread_id: ThreadId,
    pub title: String,
    pub sources: Vec<SourceReference>,
}

pub fn ticket_projects<T: Borrow<Thread>>(threads: &[T]) -> BTreeSet<&str> {
    threads
        .iter()
        .flat_map(|thread| &thread.borrow().contexts)
        .flat_map(|context| {
            let (key, links) = match &context.context {
                Context::Ticket(ticket) => (Some(&ticket.key), ticket.relations.links.as_slice()),
                Context::PullRequest(pr) => (pr.ticket.as_ref(), [].as_slice()),
                Context::Slack(slack) => (slack.ticket.as_ref(), [].as_slice()),
                Context::Note(_) => (None, [].as_slice()),
            };
            key.into_iter()
                .chain(links.iter().map(|link| &link.other.key))
        })
        .filter_map(|key| key.as_str().split_once('-').map(|(project, _)| project))
        .collect()
}

pub struct Redactor<'a> {
    projects: &'a BTreeSet<&'a str>,
    sources: BTreeSet<SourceReference>,
}

impl<'a> Redactor<'a> {
    pub fn new(thread: &Thread, projects: &'a BTreeSet<&'a str>) -> Self {
        let mut sources = BTreeSet::new();
        for context in &thread.contexts {
            match &context.context {
                Context::Ticket(ticket) => {
                    sources.insert(SourceReference::Ticket {
                        key: ticket.key.clone(),
                        url: ticket.url.clone(),
                    });
                }
                Context::PullRequest(pr) => {
                    sources.insert(SourceReference::PullRequest {
                        repo: pr.repo.clone(),
                        number: pr.number,
                        url: pr.url.clone(),
                    });
                    if let Some(key) = &pr.ticket {
                        sources.insert(SourceReference::Mention(key.to_string()));
                    }
                }
                Context::Slack(slack) => {
                    sources.insert(SourceReference::Url(slack.permalink.clone()));
                    if let Some(key) = &slack.ticket {
                        sources.insert(SourceReference::Mention(key.to_string()));
                    }
                }
                Context::Note(_) => {}
            }
        }
        Self { projects, sources }
    }

    pub fn text(&mut self, text: &str) -> String {
        struct Redact<'a, 'b>(&'a mut Redactor<'b>);

        impl Replacer for Redact<'_, '_> {
            fn replace_append(&mut self, caps: &Captures<'_>, dst: &mut String) {
                dst.push_str(self.0.replacement(caps));
            }
        }

        REFERENCE.replace_all(text, Redact(self)).trim().to_owned()
    }

    fn replacement<'text>(&mut self, captures: &Captures<'text>) -> &'text str {
        if let Some(url) = captures.name("url") {
            let trimmed = url.as_str().trim_end_matches(['.', ',', ';', '!', '?']);
            self.sources
                .insert(SourceReference::Url(trimmed.to_owned()));
            return url.as_str().strip_prefix(trimmed).unwrap_or("");
        }
        if let Some(pr) = captures.name("pr") {
            self.sources
                .insert(SourceReference::Mention(pr.as_str().to_owned()));
            return "";
        }
        if let Some(key) = captures.name("key") {
            let is_ticket = TicketKey::parse(key.as_str()).is_some()
                || captures.name("project").is_some_and(|project| {
                    self.projects
                        .iter()
                        .any(|known| known.eq_ignore_ascii_case(project.as_str()))
                });
            if is_ticket {
                self.sources
                    .insert(SourceReference::Mention(key.as_str().to_owned()));
                return "";
            }
            return key.as_str();
        }
        ""
    }

    pub fn finish(self, thread: &Thread) -> ThreadReference {
        ThreadReference {
            thread_id: thread.id.clone(),
            title: thread.title.clone(),
            sources: self.sources.into_iter().collect(),
        }
    }
}
