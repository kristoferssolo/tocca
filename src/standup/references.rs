use crate::domain::{Context, Thread, TicketKey};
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

pub fn redact(text: &str, projects: &BTreeSet<&str>) -> String {
    struct Redact<'a>(&'a BTreeSet<&'a str>);

    impl Replacer for Redact<'_> {
        fn replace_append(&mut self, caps: &Captures<'_>, dst: &mut String) {
            dst.push_str(replacement(caps, self.0));
        }
    }

    REFERENCE
        .replace_all(text, Redact(projects))
        .trim()
        .to_owned()
}

fn replacement<'text>(captures: &Captures<'text>, projects: &BTreeSet<&str>) -> &'text str {
    if let Some(url) = captures.name("url") {
        let trimmed = url.as_str().trim_end_matches(['.', ',', ';', '!', '?']);
        return url.as_str().strip_prefix(trimmed).unwrap_or("");
    }
    if captures.name("pr").is_some() {
        return "";
    }
    if let Some(key) = captures.name("key") {
        let is_ticket = TicketKey::parse(key.as_str()).is_some()
            || captures.name("project").is_some_and(|project| {
                projects
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(project.as_str()))
            });
        return if is_ticket { "" } else { key.as_str() };
    }
    ""
}
