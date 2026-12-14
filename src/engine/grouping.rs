use crate::domain::{Context, PullRequest, ThreadId, TicketKey, pull_request_url};
use std::collections::{BTreeMap, HashMap};

/// Groups contexts by ticket, pull request, Slack conversation, or note.
pub(super) fn group_contexts<'a>(
    contexts: &'a [Context],
    jira_projects: &[&str],
) -> HashMap<ThreadId, Vec<&'a Context>> {
    let mut pull_requests: Option<HashMap<u64, Vec<&'a PullRequest>>> = None;

    let mut groups = HashMap::<_, Vec<_>>::with_capacity(contexts.len().div_ceil(2));
    let mut notes = BTreeMap::new();
    for context in contexts {
        let id = match context {
            Context::Ticket(ticket) => ThreadId::for_ticket(&ticket.key),
            Context::PullRequest(pr) => pull_request_thread(pr, jira_projects),
            Context::Slack(slack) => slack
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
            Context::Note(note) => {
                notes.insert(
                    ThreadId::for_note(&note.id),
                    (note.thread.as_ref(), context),
                );
                continue;
            }
        };
        groups.entry(id).or_default().push(context);
    }

    // Resolve note targets first so a note can attach to a standalone note in
    // any input order. In a cycle the last note visited becomes a standalone
    // thread. Starting with the smallest unresolved ID makes that choice stable.
    let mut chain = Vec::new();
    while let Some(first) = notes.pop_first() {
        let mut next = Some(first);
        while let Some((id, (target, context))) = next {
            chain.push((id, target, context));
            next = target.and_then(|target| notes.remove_entry(target));
        }
        while let Some((id, target, context)) = chain.pop() {
            if let Some(group) = target.and_then(|target| groups.get_mut(target)) {
                group.push(context);
            } else {
                groups.entry(id).or_default().push(context);
            }
        }
    }

    groups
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
mod tests {
    use super::*;
    use crate::{
        domain::{
            ChannelKind, Checks, Discussion, Mark, Message, Note, NoteId, Person, PrRole, PrState,
            Relations, ReviewDecision, SlackThread, Staging, StatusCategory, Thread, ThreadState,
            Ticket, Turn,
        },
        engine::{Input, WorkflowConfig, build_threads},
    };
    use claims::{assert_none, assert_ok, assert_some, assert_some_eq};
    use jiff::Timestamp;
    use rstest::rstest;
    use std::collections::HashSet;

    fn time(second: i64) -> Timestamp {
        assert_ok!(Timestamp::from_second(second))
    }

    fn snapshot(contexts: &[Context], marks: &HashMap<ThreadId, Mark>) -> Vec<Thread> {
        build_threads(
            &Input {
                contexts,
                marks,
                context_marks: &HashMap::new(),
                shared_for_review: &HashSet::new(),
                jira_projects: &["TWR"],
                workflow: &WorkflowConfig::default(),
                auto_transitions: &HashMap::new(),
                auto_settle_on_merge: true,
            },
            time(20),
        )
    }

    fn pr(repo: &str, number: u64, title: &str, ticket: Option<TicketKey>) -> Context {
        Context::PullRequest(PullRequest {
            repo: repo.to_owned(),
            number,
            title: title.to_owned(),
            url: format!("https://github.com/{repo}/pull/{number}"),
            description: String::new(),
            author: Person {
                id: "pat".to_owned(),
                name: "Pat".to_owned(),
            },
            role: PrRole::Author,
            state: PrState::Open,
            checks: Checks::Pending,
            review: ReviewDecision::Pending,
            unanswered: Vec::new(),
            ticket,
            updated_at: time(8),
            merged_at: None,
            head_branch: String::new(),
            base_branch: String::new(),
            staging: Staging::Untracked,
        })
    }

    fn slack(thread_ts: &str, texts: &[&str], ticket: Option<TicketKey>) -> Context {
        Context::Slack(SlackThread {
            skipped: 0,
            channel_id: "C-TOWERS".to_owned(),
            channel_name: "tower-planning".to_owned(),
            kind: ChannelKind::Channel,
            thread_ts: thread_ts.to_owned(),
            permalink: "https://example.test/slack/towers".to_owned(),
            messages: (9..)
                .zip(texts)
                .map(|(second, text)| Message {
                    author: Person {
                        id: "pat".to_owned(),
                        name: "Pat".to_owned(),
                    },
                    from_me: false,
                    text: (*text).to_owned(),
                    at: time(second),
                    url: None,
                    mentions_me: false,
                })
                .collect(),
            ticket,
        })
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
            contexts.push(pr(
                "example/blocks",
                42,
                "Stack the blocks",
                Some(key.clone()),
            ));
        }
        if include_ticket {
            contexts.push(Context::Ticket(Ticket {
                key,
                summary: "Build a tower".to_owned(),
                status: "Building".to_owned(),
                category: StatusCategory::InProgress,
                url: "https://example.test/browse/TWR-17".to_owned(),
                updated_at: time(12),
                discussion: Discussion::default(),
                relations: Relations::default(),
            }));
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
    #[case::url(&["See https://github.com/example/blocks/pull/42"], "pr:example/blocks#42")]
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
}
