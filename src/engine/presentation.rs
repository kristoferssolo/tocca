use crate::{
    domain::{Context, Message, Ticket},
    mrkdwn,
};
use jiff::Timestamp;

const SLACK_TITLE_CHARS: usize = 80;

pub(super) fn title(contexts: &[&Context], ticket: Option<&Ticket>) -> String {
    if let Some(ticket) = ticket {
        return ticket.summary.clone();
    }

    if let Some(pr_title) = contexts.iter().find_map(|context| match context {
        Context::PullRequest(pr) => Some(&pr.title),
        _ => None,
    }) {
        return pr_title.clone();
    }

    if let Some(mut text) = contexts
        .iter()
        .filter_map(|context| match context {
            Context::Slack(slack) => Some(&slack.messages),
            _ => None,
        })
        .flatten()
        .filter(|message| !message.text.trim().is_empty())
        .map(|message| mrkdwn::plain(&message.text))
        .find(|text| !text.is_empty())
    {
        let mut indices = text.char_indices();
        if let Some((cut, _)) = indices.nth(SLACK_TITLE_CHARS.saturating_sub(1))
            && indices.next().is_some()
        {
            text.truncate(cut);
            text.push('…');
        }
        return text;
    }

    contexts
        .iter()
        .find_map(|context| match context {
            Context::Note(note) => Some(&note.text),
            _ => None,
        })
        .or_else(|| {
            contexts.iter().find_map(|context| match context {
                Context::Slack(slack) => Some(&slack.channel_name),
                _ => None,
            })
        })
        .cloned()
        .unwrap_or_default()
}

pub(super) fn project(contexts: &[&Context]) -> Option<String> {
    contexts
        .iter()
        .find_map(|context| match context {
            Context::PullRequest(pr) => Some(
                pr.repo
                    .rsplit_once('/')
                    .map_or(pr.repo.as_str(), |(_, repo)| repo),
            ),
            _ => None,
        })
        .or_else(|| {
            contexts.iter().find_map(|context| match context {
                Context::Slack(slack) => Some(slack.channel_name.as_str()),
                _ => None,
            })
        })
        .map(str::to_owned)
}

pub(super) fn updated_at(contexts: &[&Context]) -> Timestamp {
    contexts
        .iter()
        .filter_map(|context| context_updated_at(context))
        .max()
        .unwrap_or(Timestamp::UNIX_EPOCH)
}

/// [`updated_at`] without informational messages, which must not reopen a
/// settled item. `None` when `contexts` hold nothing else.
pub(super) fn active_at(contexts: &[&Context]) -> Option<Timestamp> {
    contexts
        .iter()
        .filter_map(|context| match context {
            Context::Slack(slack) if slack.messages.iter().any(Message::is_informational) => slack
                .messages
                .iter()
                .rfind(|message| !message.is_informational())
                .map(|message| message.at),
            _ => context_updated_at(context),
        })
        .max()
}

fn context_updated_at(context: &Context) -> Option<Timestamp> {
    match context {
        Context::Ticket(ticket) => Some(ticket.updated_at),
        Context::PullRequest(pr) => Some(pr.updated_at),
        Context::Slack(slack) => slack
            .messages
            .last()
            .map(|message| message.at)
            .or_else(|| slack_timestamp(&slack.thread_ts)),
        Context::Note(note) => Some(note.created_at),
    }
}

// Even when no messages were fetched, Slack's thread identifier carries the
// root message's time. Parse the decimal fraction without losing precision.
fn slack_timestamp(thread_ts: &str) -> Option<Timestamp> {
    let (seconds, fraction) = thread_ts.split_once('.')?;
    if fraction.is_empty()
        || fraction.len() > 9
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let mut nanos: i32 = fraction.parse().ok()?;
    for _ in fraction.len()..9 {
        nanos = nanos.checked_mul(10)?;
    }
    Timestamp::new(seconds.parse().ok()?, nanos).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{ChannelKind, ReadState, SlackThread, Thread, ThreadState, Turn},
        engine::{Input, WorkflowConfig, build_threads},
        fixtures::builders,
    };
    use claims::{assert_ok, assert_some_eq};
    use rstest::rstest;
    use std::collections::{HashMap, HashSet};

    fn time(second: i64) -> Timestamp {
        assert_ok!(Timestamp::from_second(second))
    }

    fn slack_thread(speakers: &[bool], first_message: &str, thread_ts: &str) -> Thread {
        let pat = builders::person("pat", "Pat");
        let messages = (2..)
            .zip(speakers)
            .enumerate()
            .map(|(index, (second, &from_me))| Message {
                from_me,
                ..builders::message(
                    &pat,
                    if index == 0 { first_message } else { "A reply" },
                    time(second),
                )
            })
            .collect();
        let mut threads = build_threads(
            &Input {
                contexts: &[Context::Slack(SlackThread {
                    channel_id: "C-TOWERS".to_owned(),
                    thread_ts: thread_ts.to_owned(),
                    ..builders::slack("tower-planning", ChannelKind::Channel, messages, None)
                })],
                marks: &HashMap::new(),
                waits: &HashMap::new(),
                context_marks: &HashMap::new(),
                shared_for_review: &HashSet::new(),
                jira_projects: &[],
                workflow: &WorkflowConfig::default(),
                auto_transitions: &HashMap::new(),
                auto_settle_on_merge: true,
                placements: &HashMap::new(),
                reads: &ReadState::default(),
            },
            time(20),
        );
        assert_eq!(threads.len(), 1);
        threads.remove(0)
    }

    #[rstest]
    #[case::latest_from_me(&[false, true], Turn::Done, ThreadState::Settled { at: time(3) })]
    #[case::latest_from_someone_else(&[true, false], Turn::Mine, ThreadState::Inbox)]
    #[case::never_answered(&[false, false], Turn::New, ThreadState::Todo)]
    fn follows_last_slack_speaker(
        #[case] speakers: &[bool],
        #[case] turn: Turn,
        #[case] state: ThreadState,
    ) {
        let thread = slack_thread(speakers, "How tall is the tower?", "2.000000");
        assert_eq!(thread.contexts[0].turn, turn);
        assert_eq!(thread.state, state);
        assert_eq!(thread.title, "How tall is the tower?");
        assert_eq!(thread.updated_at, time(3));
    }

    #[rstest]
    #[case::root_timestamp("1.000012", assert_ok!(Timestamp::new(1, 12_000)))]
    #[case::invalid_root_timestamp("invalid", Timestamp::UNIX_EPOCH)]
    fn empty_slack_thread_is_done(#[case] thread_ts: &str, #[case] expected_time: Timestamp) {
        let thread = slack_thread(&[], "", thread_ts);
        assert_eq!(thread.contexts[0].turn, Turn::Done);
        assert_eq!(thread.state, ThreadState::Settled { at: expected_time });
        assert_eq!(thread.title, "tower-planning");
        assert_some_eq!(thread.project.as_deref(), "tower-planning");
        assert_eq!(thread.id.as_str(), format!("slack:C-TOWERS/{thread_ts}"));
        assert_eq!(thread.updated_at, expected_time);
    }

    #[test]
    fn slack_title_skips_messages_without_text() {
        let thread = slack_thread(&[false, false], "", "2.000000");
        assert_eq!(thread.title, "A reply");
    }

    #[rstest]
    #[case::fits_exactly(80, "界".repeat(80))]
    #[case::truncated(81, format!("{}…", "界".repeat(79)))]
    fn truncates_slack_title_on_character_boundary(
        #[case] length: usize,
        #[case] expected: String,
    ) {
        let thread = slack_thread(&[false], &"界".repeat(length), "2.000000");
        assert_eq!(thread.title, expected);
    }
}
