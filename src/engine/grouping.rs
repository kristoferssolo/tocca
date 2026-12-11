use std::collections::{BTreeMap, HashMap};

use crate::domain::{Context, ThreadId, TicketKey};

pub(super) fn group_contexts<'a>(
    contexts: &'a [Context],
    jira_projects: &[&str],
) -> HashMap<ThreadId, Vec<&'a Context>> {
    let mut groups = HashMap::<_, Vec<_>>::new();
    let mut notes = BTreeMap::new();
    for context in contexts {
        let id = match context {
            Context::Ticket(ticket) => ThreadId::for_ticket(&ticket.key),
            Context::PullRequest(pr) => pr
                .ticket
                .as_ref()
                .map(ThreadId::for_ticket)
                .or_else(|| {
                    TicketKey::find_in(&pr.title, jira_projects)
                        .as_ref()
                        .map(ThreadId::for_ticket)
                })
                .unwrap_or_else(|| ThreadId::for_pull_request(&pr.repo, pr.number)),
            Context::Slack(slack) => slack
                .ticket
                .as_ref()
                .map(ThreadId::for_ticket)
                .or_else(|| {
                    slack
                        .messages
                        .iter()
                        .find_map(|message| TicketKey::find_in(&message.text, jira_projects))
                        .as_ref()
                        .map(ThreadId::for_ticket)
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

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::HashSet;

    use claims::{assert_none, assert_ok, assert_some, assert_some_eq};
    use jiff::Timestamp;
    use rstest::rstest;

    use crate::{
        domain::{
            ChannelKind, Checks, Mark, Message, Note, NoteId, Person, PrRole, PrState, PullRequest,
            ReviewDecision, SlackThread, StatusCategory, Thread, ThreadState, Ticket, Turn,
        },
        engine::{Input, WorkflowConfig, build_threads},
    };

    fn time(second: i64) -> Timestamp {
        assert_ok!(Timestamp::from_second(second))
    }

    fn snapshot(contexts: &[Context], marks: &HashMap<ThreadId, Mark>) -> Vec<Thread> {
        build_threads(
            &Input {
                contexts,
                marks,
                shared_for_review: &HashSet::new(),
                jira_projects: &["TWR"],
                workflow: &WorkflowConfig::default(),
            },
            time(20),
        )
    }

    fn pr(title: &str, ticket: Option<TicketKey>) -> Context {
        Context::PullRequest(PullRequest {
            repo: "example/blocks".to_owned(),
            number: 42,
            title: title.to_owned(),
            url: "https://example.test/blocks/pull/42".to_owned(),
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
        })
    }

    fn slack(ticket: Option<TicketKey>) -> Context {
        Context::Slack(SlackThread {
            channel_id: "C-TOWERS".to_owned(),
            channel_name: "tower-planning".to_owned(),
            kind: ChannelKind::Channel,
            thread_ts: "1.000000".to_owned(),
            permalink: "https://example.test/slack/towers".to_owned(),
            messages: vec![Message {
                author: Person {
                    id: "pat".to_owned(),
                    name: "Pat".to_owned(),
                },
                from_me: false,
                text: "Changes for twr-17".to_owned(),
                at: time(9),
                url: None,
            }],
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
            slack(None),
        ];
        if include_pr {
            contexts.push(pr("Stack the blocks", Some(key.clone())));
        }
        if include_ticket {
            contexts.push(Context::Ticket(Ticket {
                key,
                summary: "Build a tower".to_owned(),
                status: "Building".to_owned(),
                category: StatusCategory::InProgress,
                url: "https://example.test/browse/TWR-17".to_owned(),
                updated_at: time(12),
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

    #[test]
    fn slack_uses_explicit_group_even_when_messages_name_a_different_ticket() {
        let key = assert_some!(TicketKey::parse("TWR-33"));
        let threads = snapshot(&[slack(Some(key.clone()))], &HashMap::new());
        assert_eq!(threads[0].id, ThreadId::for_ticket(&key));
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
