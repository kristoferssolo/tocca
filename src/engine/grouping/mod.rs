use crate::domain::{Context, Placement, PullRequest, ThreadId, TicketKey, pull_request_url};
use std::collections::{BTreeMap, HashMap};

/// Groups contexts by ticket, pull request, Slack conversation, or note.
///
/// A placement overrides where its context would go. A ticket's placement
/// carries the ticket's whole work item along, so anything grouped under
/// `ticket:KEY`, including attached notes, follows it; any other context moves
/// alone. A ticket assigned to someone else stays out unless the user added it.
pub(super) fn group_contexts<'a>(
    contexts: &'a [Context],
    jira_projects: &[&str],
    placements: &HashMap<String, Placement>,
) -> HashMap<ThreadId, Vec<&'a Context>> {
    let mut pull_requests: Option<HashMap<u64, Vec<&'a PullRequest>>> = None;
    let aliases = TicketAliases::new(placements);

    let mut groups = HashMap::<_, Vec<_>>::with_capacity(contexts.len().div_ceil(2));
    let mut notes = BTreeMap::new();
    let mut key_buf = String::new();
    for context in contexts {
        let placement = if placements.is_empty() {
            None
        } else {
            context.write_key(&mut key_buf);
            placements.get(key_buf.as_str())
        };
        let id = match (context, placement) {
            (Context::Ticket(ticket), _)
                if ticket.not_mine && placement.is_none_or(|placed| placed.added_at.is_none()) =>
            {
                continue;
            }
            (Context::Ticket(ticket), _) => ThreadId::for_ticket(&ticket.key),
            (Context::Note(note), _) => {
                let target =
                    placement.map_or(note.thread.as_ref(), |placed| placed.target.as_ref());
                notes.insert(
                    ThreadId::for_note(&note.id),
                    (
                        target.cloned().map(|target| aliases.resolve(target)),
                        context,
                    ),
                );
                continue;
            }
            (_, Some(placed)) => placed
                .target
                .clone()
                .unwrap_or_else(|| ThreadId::from_stored(key_buf.clone())),
            (Context::PullRequest(pr), None) => pull_request_thread(pr, jira_projects),
            (Context::Slack(slack), None) => slack
                .ticket
                .as_ref()
                .map(ThreadId::for_ticket)
                .or_else(|| {
                    if jira_projects.is_empty() {
                        return None;
                    }
                    slack
                        .messages
                        .iter()
                        .find_map(|message| TicketKey::find_in(&message.text, jira_projects))
                        .as_ref()
                        .map(ThreadId::for_ticket)
                })
                .or_else(|| {
                    let pull_requests = pull_requests.get_or_insert_with(|| {
                        let mut by_number: HashMap<u64, Vec<&'a PullRequest>> = HashMap::new();
                        for candidate in contexts {
                            if let Context::PullRequest(pr) = candidate {
                                by_number.entry(pr.number).or_default().push(pr);
                            }
                        }
                        by_number
                    });
                    if pull_requests.is_empty() {
                        return None;
                    }
                    slack
                        .messages
                        .iter()
                        .flat_map(|message| pull_request_references(&message.text))
                        .find_map(|(repo, number)| {
                            matching_pull_request(pull_requests.get(&number)?, repo)
                        })
                        .map(|pr| pull_request_thread(pr, jira_projects))
                })
                .unwrap_or_else(|| ThreadId::for_slack_thread(&slack.channel_id, &slack.thread_ts)),
        };
        groups.entry(aliases.resolve(id)).or_default().push(context);
    }

    // Resolve note targets first so a note can attach to a standalone note in
    // any input order. In a cycle the last note visited becomes a standalone
    // thread. Starting with the smallest unresolved ID makes that choice stable.
    let mut chain = Vec::new();
    while let Some(first) = notes.pop_first() {
        let mut next = Some(first);
        while let Some((id, (target, context))) = next {
            next = target
                .as_ref()
                .and_then(|target| notes.remove_entry(target));
            chain.push((id, target, context));
        }
        while let Some((id, target, context)) = chain.pop() {
            if let Some(group) = target.as_ref().and_then(|target| groups.get_mut(target)) {
                group.push(context);
            } else {
                groups.entry(id).or_default().push(context);
            }
        }
    }

    groups
}

/// Where each moved ticket took its work item
struct TicketAliases<'a>(HashMap<&'a str, &'a ThreadId>);

impl<'a> TicketAliases<'a> {
    fn new(placements: &'a HashMap<String, Placement>) -> Self {
        Self(
            placements
                .iter()
                .filter(|(key, _)| key.starts_with("ticket:"))
                .filter_map(|(key, placed)| Some((key.as_str(), placed.target.as_ref()?)))
                .collect(),
        )
    }

    /// Follows ticket moves from `id` to the work item they end in. Moves that
    /// form a cycle leave `id` where it is.
    fn resolve(&self, id: ThreadId) -> ThreadId {
        let Some(&first) = self.0.get(id.as_str()) else {
            return id;
        };
        let mut current = first;
        let mut seen = Vec::new();
        while let Some(&next) = self.0.get(current.as_str()) {
            if next == &id || seen.contains(&next) {
                return id;
            }
            seen.push(next);
            current = next;
        }
        current.clone()
    }
}

fn pull_request_thread(pr: &PullRequest, jira_projects: &[&str]) -> ThreadId {
    pr.ticket
        .as_ref()
        .map(ThreadId::for_ticket)
        .or_else(|| {
            TicketKey::find_in(&pr.title, jira_projects)
                .as_ref()
                .map(ThreadId::for_ticket)
        })
        .unwrap_or_else(|| ThreadId::for_pull_request(&pr.repo, pr.number))
}

fn matching_pull_request<'a>(
    candidates: &[&'a PullRequest],
    repo: &str,
) -> Option<&'a PullRequest> {
    let qualified = repo.contains('/');
    let mut matches = candidates.iter().copied().filter(|pr| {
        let name = if qualified {
            &pr.repo
        } else {
            pr.repo.rsplit('/').next().unwrap_or(&pr.repo)
        };
        name.eq_ignore_ascii_case(repo)
    });
    let pr = matches.next()?;
    matches
        .all(|other| other.repo.eq_ignore_ascii_case(&pr.repo))
        .then_some(pr)
}

fn pull_request_references(text: &str) -> impl Iterator<Item = (&str, u64)> {
    text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '<' | '>' | '|' | '(' | ')' | '[' | ']' | '`' | '"' | '\'' | ',' | ';' | '!'
            )
    })
    .filter_map(|token| {
        let token = token.trim_end_matches(['.', ':', '?']);
        pull_request_url(token).or_else(|| {
            let (repo, number) = token.split_once('#')?;
            let valid_name = |name: &str| {
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            };
            let valid_repo = repo.split_once('/').map_or_else(
                || valid_name(repo),
                |(owner, name)| valid_name(owner) && valid_name(name),
            );
            if !valid_repo || !number.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some((repo, number.parse().ok()?))
        })
    })
}

#[cfg(test)]
mod tests;
