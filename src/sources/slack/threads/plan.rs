use crate::{domain::TicketKey, sources::slack::messages::SlackMessage};
use std::collections::HashSet;

/// What one conversation's history in the window asks for.
#[derive(Debug, Default)]
pub(super) struct Plan {
    /// Top-level messages of a DM or group DM without replies, oldest
    /// first, for [`dm_roots`] to split into [`crate::domain::SlackThread`]s.
    pub(super) top_level: Vec<SlackMessage>,
    /// Channel messages without replies that involve the user, each a
    /// [`crate::domain::SlackThread`] of its own.
    pub(super) single: Vec<SlackMessage>,
    /// Parent `ts` of the threads to read with `conversations.replies`.
    pub(super) threads: Vec<String>,
}

/// Sorts a conversation's history, newest first as Slack sends it. In a DM
/// or group DM everything involves the user; in a channel only what the user
/// wrote or was mentioned in, or a thread the user may have replied to.
pub(super) fn plan(direct: bool, history: Vec<SlackMessage>, me: &str) -> Plan {
    let in_window = history
        .iter()
        .any(|message| message.broadcast_parent().is_some())
        .then(|| {
            history
                .iter()
                .map(|message| message.ts.clone())
                .collect::<HashSet<_>>()
        });
    let mut seen_threads: HashSet<String> = HashSet::new();
    let mut plan = Plan::default();
    let mut read_thread = |parent: &str| {
        if !seen_threads.contains(parent) {
            let owned = parent.to_owned();
            seen_threads.insert(owned.clone());
            plan.threads.push(owned);
        }
    };
    for message in history.into_iter().rev() {
        let is_broadcast = if let Some(parent) = message.broadcast_parent() {
            // A parent in the window decides for its thread; an older one has
            // to be read to tell.
            if !in_window
                .as_ref()
                .is_some_and(|timestamps| timestamps.contains(parent))
            {
                read_thread(parent);
            }
            true
        } else {
            if message.reply_count > 0 && (direct || message.may_involve_thread(me)) {
                read_thread(&message.ts);
            }
            false
        };
        if !message.is_conversation() || is_broadcast || message.reply_count > 0 {
            continue;
        }
        if direct {
            plan.top_level.push(message);
        } else if message.involves(me) {
            plan.single.push(message);
        }
    }
    plan
}

/// Splits the top-level messages of a DM or group DM, oldest first, into
/// conversations rooted at their first message. Each message starts its own,
/// as each can be about different work. The one exception: a message of the
/// user's that names no ticket or pull request answers the messages naming
/// none that others sent since the user's previous such answer, and joins
/// each of them. A message that names work is answered only in its own Slack
/// thread or by hand, so a reply about one project never settles another's.
pub(super) fn dm_roots(
    top_level: Vec<SlackMessage>,
    me: &str,
    projects: &[&str],
) -> Vec<Vec<SlackMessage>> {
    let mut roots: Vec<Vec<SlackMessage>> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    for message in top_level {
        let mine = message.user.as_deref() == Some(me);
        let unlinked = !names_work(&message, projects);
        if mine
            && unlinked
            && let Some((&last, rest)) = open.split_last()
        {
            for &index in rest {
                if let Some(root) = roots.get_mut(index) {
                    root.push(message.clone());
                }
            }
            if let Some(root) = roots.get_mut(last) {
                root.push(message);
            }
            open.clear();
            continue;
        }
        if !mine && unlinked {
            open.push(roots.len());
        }
        roots.push(vec![message]);
    }
    roots
}

/// Whether `message` names a ticket or a pull request: a key of `projects`,
/// a pull request link, or a `#` number. Erring toward yes keeps a reply from
/// answering a message about other work.
fn names_work(message: &SlackMessage, projects: &[&str]) -> bool {
    let text = &message.text;
    TicketKey::find_in(text, projects).is_some()
        || text.contains("/pull/")
        || text
            .split('#')
            .skip(1)
            .any(|after| after.starts_with(|c: char| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::slack::{
        Page,
        messages::MessagePage,
        tests::{ME, fixture_json},
    };
    use rstest::rstest;
    use serde_json::{Value, json};

    fn history(name: &str) -> Vec<SlackMessage> {
        let page: MessagePage = serde_json::from_value(fixture_json(name)).unwrap();
        page.into_parts().0
    }

    fn message(value: Value) -> SlackMessage {
        serde_json::from_value(value).unwrap()
    }

    fn timestamps(messages: &[SlackMessage]) -> Vec<&str> {
        messages.iter().map(|message| message.ts.as_str()).collect()
    }

    #[test]
    fn dm_history_keeps_threaded_messages_out_of_the_top_level() {
        let mut history = history("history_dm.json");
        history.insert(
            0,
            message(json!({
                "user": "U0ADA",
                "text": "And DEMO-57, in this thread?",
                "ts": "1796990000.000100",
                "thread_ts": "1796990000.000100",
                "reply_count": 1,
                "reply_users": ["U0ME"],
                "reply_users_count": 1,
            })),
        );
        let plan = plan(true, history, ME);
        assert_eq!(
            timestamps(&plan.top_level),
            ["1796985000.000900", "1796988600.000800"]
        );
        assert_eq!(timestamps(&plan.single), [""; 0]);
        assert_eq!(plan.threads, ["1796990000.000100"]);
    }

    fn said(user: &str, text: &str, ts: &str) -> SlackMessage {
        message(json!({ "user": user, "text": text, "ts": ts }))
    }

    fn roots(messages: Vec<SlackMessage>) -> Vec<Vec<String>> {
        dm_roots(messages, ME, &["DEMO"])
            .iter()
            .map(|root| root.iter().map(|message| message.text.clone()).collect())
            .collect()
    }

    #[test]
    fn each_dm_message_about_work_stands_alone_even_from_one_sender() {
        let split = roots(vec![
            said("U0ADA", "Can you check DEMO-42?", "1.1"),
            said("U0ADA", "Also DEMO-57 fails on staging", "1.2"),
            said(ME, "On it", "1.3"),
        ]);
        assert_eq!(
            split,
            [
                vec!["Can you check DEMO-42?"],
                vec!["Also DEMO-57 fails on staging"],
                vec!["On it"],
            ]
        );
    }

    #[test]
    fn a_plain_reply_answers_only_the_plain_messages_since_the_last_one() {
        let split = roots(vec![
            said("U0ADA", "Morning", "1.1"),
            said(
                "U0ADA",
                "See https://github.com/northwind/web/pull/91",
                "1.2",
            ),
            said("U0ADA", "Lunch?", "1.3"),
            said(ME, "Sure", "1.4"),
            said(ME, "DEMO-42 is merged", "1.5"),
            said("U0ADA", "Thanks!", "1.6"),
        ]);
        assert_eq!(
            split,
            [
                vec!["Morning", "Sure"],
                vec!["See https://github.com/northwind/web/pull/91"],
                vec!["Lunch?", "Sure"],
                vec!["DEMO-42 is merged"],
                vec!["Thanks!"],
            ]
        );
    }

    #[rstest]
    #[case::ticket_key("Is DEMO-42 done?", true)]
    #[case::other_project("Is OPS-42 done?", false)]
    #[case::pull_request_link("<https://github.com/northwind/web/pull/91|web#91>", true)]
    #[case::short_reference("web#91 is ready", true)]
    #[case::channel_name("see #general", false)]
    #[case::plain("Lunch?", false)]
    fn messages_that_name_work_are_tied_to_it(#[case] text: &str, #[case] expected: bool) {
        assert_eq!(names_work(&said("U0ADA", text, "1.1"), &["DEMO"]), expected);
    }

    #[rstest]
    #[case::parent_in_window(true, Vec::new())]
    #[case::parent_before_window(false, vec!["1796900000.000100"])]
    fn broadcast_replies_read_threads_whose_parent_is_older(
        #[case] parent_in_window: bool,
        #[case] expected: Vec<&str>,
    ) {
        let mut history = vec![message(json!({
            "subtype": "thread_broadcast",
            "user": "U0LIN",
            "text": "Fixed it, see thread",
            "ts": "1796986800.000200",
            "thread_ts": "1796900000.000100",
        }))];
        if parent_in_window {
            history.push(message(json!({
                "user": "U0ADA",
                "text": "Who knows the cron setup?",
                "ts": "1796900000.000100",
                "thread_ts": "1796900000.000100",
                "reply_count": 1,
                "reply_users": ["U0LIN"],
                "reply_users_count": 1,
            })));
        }
        let plan = plan(false, history, ME);
        assert_eq!(plan.threads, expected);
        assert_eq!(timestamps(&plan.single), [""; 0]);
    }
}
