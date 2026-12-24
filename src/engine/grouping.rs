use crate::domain::{
    Context, Placement, PullRequest, SlackThread, ThreadId, TicketKey, pull_request_url,
};
use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write as _,
};

/// Groups contexts by ticket, pull request, Slack conversation, or note.
///
/// A placement overrides where its context would go. A ticket's placement
/// carries the ticket's whole work item along, so anything grouped under
/// `ticket:KEY`, including attached notes, follows it; any other context moves
/// alone. A ticket assigned to someone else stays out unless the user added it.
pub(super) fn group_contexts<'a>(
    context_slices: &[&'a [Context]],
    jira_projects: &[&str],
    placements: &HashMap<String, Placement>,
) -> HashMap<ThreadId, Vec<&'a Context>> {
    let total_contexts: usize = context_slices.iter().map(|slice| slice.len()).sum();
    let mut pull_requests: Option<HashMap<u64, Vec<&'a PullRequest>>> = None;
    let aliases = TicketAliases::new(placements);

    let mut groups = HashMap::<ThreadId, Vec<&'a Context>>::with_capacity(total_contexts.div_ceil(2));
    let mut notes = BTreeMap::new();
    let mut key_buf = String::new();
    let mut id_buf = String::new();
    for context in context_slices.iter().flat_map(|slice| slice.iter()) {
        let placement = if placements.is_empty() {
            None
        } else {
            context.write_key(&mut key_buf);
            placements.get(key_buf.as_str())
        };
        let resolved: &str = match (context, placement) {
            (Context::Ticket(ticket), _)
                if ticket.not_mine && placement.is_none_or(|placed| placed.added_at.is_none()) =>
            {
                continue;
            }
            (Context::Ticket(ticket), _) => {
                write_ticket_id(&mut id_buf, ticket.key.as_str());
                aliases.resolve_str(&id_buf)
            }
            (Context::Note(note), _) => {
                let target =
                    placement.map_or(note.thread.as_ref(), |placed| placed.target.as_ref());
                notes.insert(
                    ThreadId::for_note(&note.id),
                    (
                        target.map(|target| aliases.resolve_owned(target)),
                        context,
                    ),
                );
                continue;
            }
            (_, Some(placed)) => {
                let raw = placed
                    .target
                    .as_ref()
                    .map_or(key_buf.as_str(), ThreadId::as_str);
                aliases.resolve_str(raw)
            }
            (Context::PullRequest(pr), None) => {
                write_pull_request_id(&mut id_buf, pr, jira_projects);
                aliases.resolve_str(&id_buf)
            }
            (Context::Slack(slack), None) => {
                write_slack_id(
                    &mut id_buf,
                    slack,
                    context_slices,
                    jira_projects,
                    &mut pull_requests,
                );
                aliases.resolve_str(&id_buf)
            }
        };
        if let Some(group) = groups.get_mut(resolved) {
            group.push(context);
        } else {
            groups.insert(ThreadId::from_stored(resolved.to_owned()), vec![context]);
        }
    }

    attach_notes(&mut groups, notes);
    groups
}

fn write_slack_id<'a>(
    id_buf: &mut String,
    slack: &SlackThread,
    context_slices: &[&'a [Context]],
    jira_projects: &[&str],
    pull_requests: &mut Option<HashMap<u64, Vec<&'a PullRequest>>>,
) {
    if let Some(ticket) = &slack.ticket {
        write_ticket_id(id_buf, ticket.as_str());
    } else if let Some((project, number)) = (!jira_projects.is_empty())
        .then(|| {
            slack
                .messages
                .iter()
                .find_map(|message| TicketKey::find_in_parts(&message.text, jira_projects))
        })
        .flatten()
    {
        write_ticket_parts_id(id_buf, project, number);
    } else if let Some(pr) = find_slack_pr(slack, context_slices, pull_requests) {
        write_pull_request_id(id_buf, pr, jira_projects);
    } else {
        id_buf.clear();
        let _ = write!(id_buf, "slack:{}/{}", slack.channel_id, slack.thread_ts);
    }
}

fn find_slack_pr<'a>(
    slack: &SlackThread,
    context_slices: &[&'a [Context]],
    pull_requests: &mut Option<HashMap<u64, Vec<&'a PullRequest>>>,
) -> Option<&'a PullRequest> {
    let pull_requests = pull_requests.get_or_insert_with(|| {
        let mut by_number: HashMap<u64, Vec<&'a PullRequest>> = HashMap::new();
        for candidate in context_slices.iter().flat_map(|slice| slice.iter()) {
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
        .find_map(|(repo, number)| matching_pull_request(pull_requests.get(&number)?, repo))
}

/// Resolve note targets first so a note can attach to a standalone note in
/// any input order. In a cycle the last note visited becomes a standalone
/// thread. Starting with the smallest unresolved ID makes that choice stable.
fn attach_notes<'a>(
    groups: &mut HashMap<ThreadId, Vec<&'a Context>>,
    mut notes: BTreeMap<ThreadId, (Option<ThreadId>, &'a Context)>,
) {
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
    fn resolve_str<'b>(&'a self, id: &'b str) -> &'b str
    where
        'a: 'b,
    {
        let Some(&first) = self.0.get(id) else {
            return id;
        };
        let mut current = first;
        let mut seen = Vec::new();
        while let Some(&next) = self.0.get(current.as_str()) {
            if next.as_str() == id || seen.contains(&next) {
                return id;
            }
            seen.push(next);
            current = next;
        }
        current.as_str()
    }

    fn resolve_owned(&self, id: &ThreadId) -> ThreadId {
        let resolved = self.resolve_str(id.as_str());
        if resolved == id.as_str() {
            id.clone()
        } else {
            ThreadId::from_stored(resolved.to_owned())
        }
    }
}

fn write_ticket_id(buf: &mut String, key: &str) {
    buf.clear();
    buf.push_str("ticket:");
    buf.push_str(key);
}

fn write_ticket_parts_id(buf: &mut String, project: &str, number: &str) {
    buf.clear();
    buf.push_str("ticket:");
    for byte in project.bytes() {
        buf.push(char::from(byte.to_ascii_uppercase()));
    }
    buf.push('-');
    buf.push_str(number);
}

fn write_pull_request_id(buf: &mut String, pr: &PullRequest, jira_projects: &[&str]) {
    if let Some(ticket) = &pr.ticket {
        write_ticket_id(buf, ticket.as_str());
    } else if let Some((project, number)) = TicketKey::find_in_parts(&pr.title, jira_projects) {
        write_ticket_parts_id(buf, project, number);
    } else {
        buf.clear();
        let _ = write!(buf, "pr:{}#{}", pr.repo, pr.number);
    }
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
mod tests {
    use super::*;
    use crate::{
        domain::{
            Action, ChannelKind, Checks, Mark, Message, Note, NoteId, Placed, PrRole, PrState,
            ReadState, SlackThread, StatusCategory, Thread, ThreadState, Ticket, Turn,
        },
        engine::{Input, WorkflowConfig, build_threads},
        fixtures::builders,
    };
    use claims::{assert_none, assert_ok, assert_some, assert_some_eq};
    use jiff::Timestamp;
    use rstest::rstest;
    use std::collections::HashSet;

    fn time(second: i64) -> Timestamp {
        assert_ok!(Timestamp::from_second(second))
    }

    fn snapshot(contexts: &[Context], marks: &HashMap<ThreadId, Mark>) -> Vec<Thread> {
        placed(contexts, marks, &HashMap::new())
    }

    fn placed(
        contexts: &[Context],
        marks: &HashMap<ThreadId, Mark>,
        placements: &HashMap<String, Placement>,
    ) -> Vec<Thread> {
        build_threads(
            &Input {
                contexts,
                marks,
                waits: &HashMap::new(),
                context_marks: &HashMap::new(),
                shared_for_review: &HashSet::new(),
                jira_projects: &["TWR"],
                workflow: &WorkflowConfig::default(),
                auto_transitions: &HashMap::new(),
                auto_settle_on_merge: true,
                placements,
                reads: &ReadState::default(),
            },
            time(20),
        )
    }

    fn pr(repo: &str, number: u64, title: &str, ticket: Option<TicketKey>) -> Context {
        Context::PullRequest(PullRequest {
            repo: repo.to_owned(),
            url: format!("https://github.com/{repo}/pull/{number}"),
            role: PrRole::Author,
            state: PrState::Open,
            checks: Checks::Pending,
            ticket,
            ..builders::pull_request(
                ("blocks", number),
                title,
                builders::person("pat", "Pat"),
                time(8),
            )
        })
    }

    fn slack(thread_ts: &str, texts: &[&str], ticket: Option<TicketKey>) -> Context {
        let pat = builders::person("pat", "Pat");
        let messages = (9..)
            .zip(texts)
            .map(|(second, text)| builders::message(&pat, text, time(second)))
            .collect();
        Context::Slack(SlackThread {
            channel_id: "C-TOWERS".to_owned(),
            thread_ts: thread_ts.to_owned(),
            ..builders::slack("tower-planning", ChannelKind::Channel, messages, ticket)
        })
    }

    fn ticket(key: &str, summary: &str, category: StatusCategory) -> Ticket {
        let key = assert_some!(TicketKey::parse(key));
        assert_some!(
            match builders::ticket(&key, summary, ("Building", category), time(12)) {
                Context::Ticket(ticket) => Some(ticket),
                _ => None,
            }
        )
    }

    fn moved(target: Option<&ThreadId>) -> Placement {
        Placement {
            target: target.cloned(),
            added_at: None,
        }
    }

    fn thread<'a>(threads: &'a [Thread], id: &str) -> &'a Thread {
        assert_some!(threads.iter().find(|thread| thread.id.as_str() == id))
    }

    fn note(id: &str, thread: Option<ThreadId>, text: &str, second: i64) -> Context {
        Context::Note(Note {
            id: NoteId(id.to_owned()),
            thread,
            text: text.to_owned(),
            created_at: time(second),
        })
    }

    #[rstest]
    #[case::explicit_key("Related to TWR-5", Some("TWR-17"), "ticket:TWR-17")]
    #[case::inferred_key("Fix twr-17", None, "ticket:TWR-17")]
    #[case::unconfigured_prefix("Use UTF-8", None, "pr:example/blocks#42")]
    fn groups_pr_even_without_fetched_ticket(
        #[case] title: &str,
        #[case] key: Option<&str>,
        #[case] id: &str,
    ) {
        let threads = snapshot(
            &[pr(
                "example/blocks",
                42,
                title,
                key.map(|key| assert_some!(TicketKey::parse(key))),
            )],
            &HashMap::new(),
        );
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].id.as_str(), id);
        assert_eq!(threads[0].title, title);
        assert_some_eq!(threads[0].project.as_deref(), "blocks");
    }

    #[rstest]
    #[case::ticket_and_pr(true, true, "Build a tower", "blocks")]
    #[case::pr_and_slack(false, true, "Stack the blocks", "blocks")]
    #[case::slack_only(false, false, "Changes for twr-17", "tower-planning")]
    fn groups_contexts_and_picks_title_project_and_latest_update(
        #[case] include_ticket: bool,
        #[case] include_pr: bool,
        #[case] title: &str,
        #[case] project: &str,
    ) {
        let key = assert_some!(TicketKey::parse("TWR-17"));
        let id = ThreadId::for_ticket(&key);
        let mut contexts = vec![
            note("attached", Some(id.clone()), "Add a wider base", 11),
            note("unrelated", None, "Order more blocks", 10),
            slack("1.000000", &["Changes for twr-17"], None),
        ];
        if include_pr {
            contexts.push(pr("example/blocks", 42, "Stack the blocks", Some(key)));
        }
        if include_ticket {
            contexts.push(Context::Ticket(ticket(
                "TWR-17",
                "Build a tower",
                StatusCategory::InProgress,
            )));
        }

        let threads = snapshot(&contexts, &HashMap::new());
        assert_eq!(threads.len(), 2);
        assert_eq!(threads[0].id, id);
        assert_eq!(
            threads
                .iter()
                .map(|thread| thread.contexts.len())
                .sum::<usize>(),
            contexts.len()
        );
        assert_eq!(threads[0].title, title);
        assert_some_eq!(threads[0].project.as_deref(), project);
        assert_eq!(
            threads[0].updated_at,
            time(if include_ticket { 12 } else { 11 })
        );
        assert_eq!(assert_some!(threads[0].contexts.last()).turn, Turn::Done);
        assert_eq!(threads[1].title, "Order more blocks");
        assert_eq!(threads[1].contexts.len(), 1);
        assert_none!(&threads[1].project);
    }

    #[rstest]
    #[case::wrapped_url(&["<https://github.com/EXAMPLE/Blocks/pull/42/files#diff-abc|See changes>"], "pr:example/blocks#42")]
    #[case::url_with_punctuation(&["(https://github.com/example/blocks/pull/42/changes)."], "pr:example/blocks#42")]
    #[case::shorthand(&["See BLOCKS#42."], "pr:example/blocks#42")]
    #[case::qualified_shorthand(&["See other/blocks#43."], "pr:other/blocks#43")]
    #[case::ambiguous_shorthand(&["See blocks#43."], "slack:C-TOWERS/1.000000")]
    #[case::unknown_pr(&["https://github.com/other/blocks/pull/42 or blocks#99"], "slack:C-TOWERS/1.000000")]
    #[case::other_host(&["https://another.test/example/blocks/pull/42"], "slack:C-TOWERS/1.000000")]
    #[case::first_known_pr(&["blocks#99, other/blocks#43, https://github.com/example/blocks/pull/42"], "pr:other/blocks#43")]
    #[case::first_message(&["blocks#42", "other/blocks#43"], "pr:example/blocks#42")]
    fn groups_slack_with_the_first_resolved_pull_request(
        #[case] messages: &[&str],
        #[case] expected_id: &str,
    ) {
        let contexts = [
            slack("1.000000", messages, None),
            pr("example/blocks", 42, "Stack the blocks", None),
            pr("example/blocks", 43, "Order blocks", None),
            pr("other/blocks", 43, "Paint the blocks", None),
        ];
        let threads = snapshot(&contexts, &HashMap::new());
        let grouped = assert_some!(threads.iter().find(|thread| {
            thread
                .contexts
                .iter()
                .any(|entry| entry.context == contexts[0])
        }));
        assert_eq!(grouped.id.as_str(), expected_id);
        assert_eq!(
            threads.len(),
            if expected_id.starts_with("pr:") { 3 } else { 4 }
        );
    }

    #[rstest]
    #[case::pr_ticket("Stack the blocks", Some("TWR-17"), &["blocks#42"], None, "ticket:TWR-17")]
    #[case::pr_title("Stack the blocks for TWR-17", None, &["blocks#42"], None, "ticket:TWR-17")]
    #[case::message_ticket("Stack the blocks", Some("TWR-17"), &["blocks#42", "See TWR-5"], None, "ticket:TWR-5")]
    #[case::explicit_ticket("Stack the blocks", Some("TWR-17"), &["blocks#42 and TWR-5"], Some("TWR-33"), "ticket:TWR-33")]
    fn resolves_slack_ticket_keys_before_pull_request_references(
        #[case] pr_title: &str,
        #[case] pr_ticket: Option<&str>,
        #[case] messages: &[&str],
        #[case] slack_ticket: Option<&str>,
        #[case] expected_id: &str,
    ) {
        let parse = |key| assert_some!(TicketKey::parse(key));
        let contexts = [
            slack("1.000000", messages, slack_ticket.map(parse)),
            pr("example/blocks", 42, pr_title, pr_ticket.map(parse)),
        ];
        let threads = snapshot(&contexts, &HashMap::new());
        assert_eq!(threads[0].id.as_str(), expected_id);
        assert_eq!(
            threads.len(),
            if expected_id == "ticket:TWR-17" { 1 } else { 2 }
        );
    }

    #[test]
    fn separate_review_posts_link_only_to_their_own_pull_request() {
        let contexts = [
            slack(
                "1.000000",
                &["<https://github.com/example/blocks/pull/42|Stack the blocks>"],
                None,
            ),
            slack(
                "2.000000",
                &[
                    "<https://github.com/example/blocks/pull/43|Paint the blocks>",
                    "Looks good",
                ],
                None,
            ),
            pr("example/blocks", 42, "Stack the blocks", None),
            pr("example/blocks", 43, "Paint the blocks", None),
        ];
        let threads = snapshot(&contexts, &HashMap::new());
        assert_eq!(threads.len(), 2);
        for (root, number) in [("1.000000", 42), ("2.000000", 43)] {
            let id = ThreadId::for_pull_request("example/blocks", number);
            let thread = assert_some!(threads.iter().find(|thread| thread.id == id));
            assert_eq!(thread.contexts.len(), 2);
            assert!(thread.contexts.iter().any(|entry| {
                matches!(&entry.context, Context::Slack(slack) if slack.thread_ts == root)
            }));
        }
    }

    #[rstest]
    #[case::standalone(None)]
    #[case::missing_target(Some(ThreadId::for_pull_request("example/blocks", 99)))]
    #[case::self_reference(Some(ThreadId::for_note(&NoteId("root".to_owned()))))]
    fn an_unattached_note_owns_its_thread(#[case] target: Option<ThreadId>) {
        let id = ThreadId::for_note(&NoteId("root".to_owned()));
        let contexts = [
            note("child", Some(id.clone()), "Try a wider base", 11),
            note("root", target, "Build a tower", 10),
        ];
        let threads = snapshot(&contexts, &HashMap::new());
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].id, id);
        assert_eq!(threads[0].contexts[0].turn, Turn::Mine);
        assert_eq!(threads[0].contexts[1].turn, Turn::Done);
        assert_eq!(threads[0].title, "Build a tower");
        assert_eq!(threads[0].updated_at, time(11));
        assert_eq!(threads[0].state, ThreadState::Inbox);

        let marks = HashMap::from([(id, Mark::Settled { at: time(12) })]);
        let settled = snapshot(&contexts, &marks);
        assert_eq!(settled[0].state, ThreadState::Settled { at: time(12) });
    }

    /// A ticket with a PR, a Slack thread, and a note, plus a second ticket
    fn two_items() -> Vec<Context> {
        let key = assert_some!(TicketKey::parse("TWR-17"));
        vec![
            Context::Ticket(ticket(
                "TWR-17",
                "Build a tower",
                StatusCategory::InProgress,
            )),
            pr("example/blocks", 42, "Stack the blocks", Some(key.clone())),
            slack("1.000000", &["Changes for twr-17"], None),
            note(
                "attached",
                Some(ThreadId::for_ticket(&key)),
                "Wider base",
                11,
            ),
            Context::Ticket(ticket(
                "TWR-18",
                "Paint the tower",
                StatusCategory::InProgress,
            )),
        ]
    }

    #[rstest]
    #[case::into_another_item(Some("ticket:TWR-18"), "ticket:TWR-18")]
    #[case::own_item(None, "pr:example/blocks#42")]
    fn moving_a_pull_request_moves_only_it(#[case] target: Option<&str>, #[case] id: &str) {
        let target = target.map(|target| ThreadId::from_stored(target.to_owned()));
        let placements =
            HashMap::from([("pr:example/blocks#42".to_owned(), moved(target.as_ref()))]);
        let threads = placed(&two_items(), &HashMap::new(), &placements);

        let ticket_item = thread(&threads, "ticket:TWR-17");
        assert_eq!(ticket_item.contexts.len(), 3);
        assert!(
            ticket_item
                .contexts
                .iter()
                .all(|entry| !matches!(entry.context, Context::PullRequest(_)))
        );
        let pr_item = thread(&threads, id);
        let entry = assert_some!(
            pr_item
                .contexts
                .iter()
                .find(|entry| matches!(entry.context, Context::PullRequest(_)))
        );
        assert_some_eq!(entry.placed, Placed::Moved);
        assert!(
            ticket_item
                .contexts
                .iter()
                .all(|entry| entry.placed.is_none())
        );
    }

    #[test]
    fn moving_a_ticket_merges_its_whole_item_and_back_to_automatic_splits_it() {
        let contexts = two_items();
        let merged_away = ThreadId::from_stored("ticket:TWR-17".to_owned());
        let target = ThreadId::from_stored("ticket:TWR-18".to_owned());
        let marks = HashMap::from([
            (merged_away, Mark::Settled { at: time(30) }),
            (target.clone(), Mark::Snoozed { until: time(40) }),
        ]);
        let placements = HashMap::from([("ticket:TWR-17".to_owned(), moved(Some(&target)))]);

        let threads = placed(&contexts, &marks, &placements);
        assert_eq!(threads.len(), 1);
        let merged = &threads[0];
        assert_eq!(merged.id, target);
        assert_eq!(merged.contexts.len(), contexts.len());
        assert_eq!(merged.title, "Paint the tower");
        assert_eq!(merged.state, ThreadState::Snoozed { until: time(40) });
        let moved_ticket = assert_some!(merged.contexts.iter().find(|entry| {
            matches!(&entry.context, Context::Ticket(ticket) if ticket.key.as_str() == "TWR-17")
        }));
        assert_some_eq!(moved_ticket.placed, Placed::Moved);
        // Only the item's own ticket offers the move to review
        assert_eq!(moved_ticket.turn, Turn::Theirs);
        let review = Action::TransitionTicket {
            key: assert_some!(TicketKey::parse("TWR-18")),
            to_status: "In review".to_owned(),
        };
        assert_some_eq!(merged.actions.first(), &review);

        let threads = snapshot(&contexts, &marks);
        assert_eq!(threads.len(), 2);
        assert_eq!(
            thread(&threads, "ticket:TWR-17").state,
            ThreadState::Settled { at: time(30) }
        );
        assert_eq!(thread(&threads, "ticket:TWR-17").contexts.len(), 4);
    }

    #[rstest]
    #[case::chain(&[("TWR-17", "TWR-18"), ("TWR-18", "TWR-19")], &["ticket:TWR-19"])]
    #[case::cycle(&[("TWR-17", "TWR-18"), ("TWR-18", "TWR-17")], &["ticket:TWR-17", "ticket:TWR-18"])]
    fn ticket_moves_follow_chains_and_ignore_cycles(
        #[case] moves: &[(&str, &str)],
        #[case] ids: &[&str],
    ) {
        let contexts = ["TWR-17", "TWR-18", "TWR-19"]
            .map(|key| Context::Ticket(ticket(key, key, StatusCategory::InProgress)));
        let placements = moves
            .iter()
            .map(|(from, to)| {
                let target = ThreadId::from_stored(format!("ticket:{to}"));
                (format!("ticket:{from}"), moved(Some(&target)))
            })
            .collect();
        let threads = placed(&contexts, &HashMap::new(), &placements);
        for id in ids {
            thread(&threads, id);
        }
        assert_eq!(
            threads
                .iter()
                .map(|thread| thread.contexts.len())
                .sum::<usize>(),
            contexts.len()
        );
    }

    #[test]
    fn a_moved_note_leaves_its_ticket() {
        let target = ThreadId::from_stored("ticket:TWR-18".to_owned());
        let placements = HashMap::from([("note:attached".to_owned(), moved(Some(&target)))]);
        let threads = placed(&two_items(), &HashMap::new(), &placements);
        assert_eq!(thread(&threads, "ticket:TWR-17").contexts.len(), 3);
        assert_eq!(thread(&threads, "ticket:TWR-18").contexts.len(), 2);
    }

    fn not_mine(mentioned_at: Option<i64>) -> Context {
        let mut other = ticket("TWR-40", "Someone else's tower", StatusCategory::ToDo);
        other.not_mine = true;
        other.discussion.comments = mentioned_at
            .map(|second| Message {
                mentions_me: true,
                ..builders::message(
                    &builders::person("sam", "Sam"),
                    "@me can you check?",
                    time(second),
                )
            })
            .into_iter()
            .collect();
        Context::Ticket(other)
    }

    #[test]
    fn a_ticket_assigned_to_someone_else_stays_out_unless_added() {
        let moved_only = HashMap::from([(
            "ticket:TWR-40".to_owned(),
            moved(Some(&ThreadId::from_stored("ticket:TWR-18".to_owned()))),
        )]);
        for placements in [HashMap::new(), moved_only] {
            assert_eq!(
                placed(&[not_mine(Some(16))], &HashMap::new(), &placements),
                []
            );
        }
    }

    #[rstest]
    #[case::quiet(None, None)]
    #[case::mentioned_before_adding(Some(14), None)]
    #[case::mentioned_after_adding(Some(16), Some(16))]
    fn an_added_ticket_assigned_to_someone_else_asks_only_through_mentions(
        #[case] mentioned_at: Option<i64>,
        #[case] ask: Option<i64>,
    ) {
        let placements = HashMap::from([(
            "ticket:TWR-40".to_owned(),
            Placement {
                target: Some(ThreadId::from_stored("ticket:TWR-18".to_owned())),
                added_at: Some(time(15)),
            },
        )]);
        let contexts = [
            not_mine(mentioned_at),
            Context::Ticket(ticket("TWR-18", "Paint the tower", StatusCategory::Done)),
        ];

        let threads = placed(&contexts, &HashMap::new(), &placements);
        assert_eq!(threads.len(), 1);
        let item = &threads[0];
        let added = assert_some!(item.contexts.iter().find(|entry| {
            matches!(&entry.context, Context::Ticket(ticket) if ticket.key.as_str() == "TWR-40")
        }));
        assert_some_eq!(added.placed, Placed::Added);
        assert_eq!(added.turn, Turn::Theirs);
        assert_eq!(added.ask, ask.map(time));
        assert_eq!(
            item.state,
            if ask.is_some() {
                ThreadState::Todo
            } else {
                ThreadState::Waiting
            }
        );
    }

    #[test]
    fn an_added_ticket_in_its_own_item_offers_no_status_actions() {
        let placements = HashMap::from([(
            "ticket:TWR-40".to_owned(),
            Placement {
                target: None,
                added_at: Some(time(5)),
            },
        )]);
        let threads = placed(&[not_mine(None)], &HashMap::new(), &placements);
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].id.as_str(), "ticket:TWR-40");
        assert_eq!(threads[0].actions, []);
        assert_eq!(threads[0].state, ThreadState::Waiting);
    }
}
