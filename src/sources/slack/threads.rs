//! Threads and DM conversations from the lookback window that involve the
//! user.
//!
//! Without `search:read`, the only way to find them is to read the history of
//! every conversation the user is in. `conversations.history` returns
//! top-level messages and thread parents with their reply counts and
//! repliers, which is enough to decide which threads to read in full with
//! `conversations.replies`.
//!
//! What this cannot see:
//!
//! - A thread whose parent is older than the window, unless a reply in the
//!   window was also sent to the channel.
//! - A mention in a reply of a channel thread the user neither started, was
//!   mentioned in at the top, nor replied to, unless Slack cut the list of
//!   repliers short, in which case the thread is read to check.
//! - Mentions of a user group, `@here`, or `@channel`.

use crate::{
    domain::SlackThread,
    sources::slack::{
        PAGE_SIZE, SlackClient, SlackError,
        conversations::{self, Conversation, ConversationPage},
        messages::{self, MessagePage, SlackMessage},
    },
};
use dioxus::logger::tracing::warn;
use jiff::Timestamp;

const REPLIES: &str = "conversations.replies";

/// How many of a thread's most recent messages a [`SlackThread`] keeps.
const MAX_MESSAGES: usize = 20;

/// What one conversation's history in the window asks for.
#[derive(Debug, Default)]
struct Plan {
    /// Top-level messages of a DM or group DM, oldest first, which together
    /// form one [`SlackThread`].
    conversation: Vec<SlackMessage>,
    /// Channel messages without replies that involve the user, each a
    /// [`SlackThread`] of its own.
    single: Vec<SlackMessage>,
    /// Parent `ts` of the threads to read with `conversations.replies`.
    threads: Vec<String>,
}

impl Plan {
    fn read_thread(&mut self, parent: &str) {
        if !self.threads.iter().any(|known| known == parent) {
            self.threads.push(parent.to_owned());
        }
    }
}

/// Sorts a conversation's history, newest first as Slack sends it. In a DM
/// or group DM everything involves the user; in a channel only what the user
/// wrote or was mentioned in, or a thread the user may have replied to.
fn plan(direct: bool, history: Vec<SlackMessage>, me: &str) -> Plan {
    let in_window: Vec<String> = history.iter().map(|message| message.ts.clone()).collect();
    let mut plan = Plan::default();
    for message in history.into_iter().rev() {
        let broadcast_parent = message.broadcast_parent().map(str::to_owned);
        if let Some(parent) = &broadcast_parent {
            // A parent in the window decides for its thread; an older one has
            // to be read to tell.
            if !in_window.contains(parent) {
                plan.read_thread(parent);
            }
        } else if message.reply_count > 0 && (direct || message.may_involve_thread(me)) {
            plan.read_thread(&message.ts);
        }
        if !message.is_conversation() {
            continue;
        }
        if direct {
            plan.conversation.push(message);
        } else if broadcast_parent.is_none() && message.reply_count == 0 && message.involves(me) {
            plan.single.push(message);
        }
    }
    plan
}

impl SlackClient {
    /// Slack threads and DM conversations from the lookback window that
    /// involve the user, in the order Slack lists the conversations.
    ///
    /// - In a channel, a thread involves the user if the user wrote or was
    ///   mentioned in any of its messages. A message without replies is a
    ///   thread of its own.
    /// - In a DM or group DM, the top-level messages form one thread with an
    ///   empty `thread_ts`, and each thread inside it is a thread of its own.
    ///
    /// Each thread keeps its most recent messages, oldest first, and its
    /// ticket is the first key found in any of its messages. The permalink
    /// points at the thread's parent, or at the latest message for the top
    /// level of a DM.
    ///
    /// # Errors
    ///
    /// Any [`SlackError`] from a request, or
    /// [`SlackError::InvalidTimestamp`] for a message whose `ts` cannot be
    /// read. One failure fails the whole sync rather than hiding a thread,
    /// except a conversation whose history the token cannot read, which is
    /// logged and skipped.
    pub async fn threads(&self) -> Result<Vec<SlackThread>, SlackError> {
        self.threads_since(self.oldest()).await
    }

    async fn threads_since(&self, oldest: Timestamp) -> Result<Vec<SlackThread>, SlackError> {
        let query = [
            ("types", conversations::TYPES),
            ("exclude_archived", "true"),
            ("limit", PAGE_SIZE),
        ];
        let conversations = self
            .get_all::<ConversationPage>(conversations::METHOD, &query)
            .await?;
        let mut threads = Vec::new();
        for conversation in &conversations {
            let history = match self.history(&conversation.id, oldest).await {
                Ok(history) => history,
                Err(error) if unreadable(&error) => {
                    warn!(channel = %conversation.id, %error, "Skipping unreadable Slack conversation");
                    continue;
                }
                Err(error) => return Err(error),
            };
            if !history.is_empty() {
                threads.extend(self.conversation_threads(conversation, history).await?);
            }
        }
        Ok(threads)
    }

    async fn conversation_threads(
        &self,
        conversation: &Conversation,
        history: Vec<SlackMessage>,
    ) -> Result<Vec<SlackThread>, SlackError> {
        let Plan {
            conversation: top_level,
            single,
            threads: parents,
        } = plan(conversation.is_direct(), history, &self.user_id);
        let other_person = match &conversation.user {
            Some(user) if conversation.is_direct() => Some(self.name(user).await?),
            _ => None,
        };
        let channel_name = conversation.display_name(other_person);
        let mut threads = Vec::new();
        threads.extend(
            self.thread(conversation, &channel_name, String::new(), top_level)
                .await?,
        );
        for message in single {
            let thread_ts = message.ts.clone();
            threads.extend(
                self.thread(conversation, &channel_name, thread_ts, vec![message])
                    .await?,
            );
        }
        for parent in parents {
            let query = [
                ("channel", conversation.id.as_str()),
                ("ts", parent.as_str()),
                ("limit", PAGE_SIZE),
            ];
            let replies = self.get_all::<MessagePage>(REPLIES, &query).await?;
            let involved = conversation.is_direct()
                || replies
                    .iter()
                    .any(|reply| reply.is_conversation() && reply.involves(&self.user_id));
            if involved {
                threads.extend(
                    self.thread(conversation, &channel_name, parent, replies)
                        .await?,
                );
            }
        }
        Ok(threads)
    }

    /// Maps `messages`, oldest first, to a thread. `thread_ts` is empty for
    /// the top level of a DM. `None` when no message is one someone wrote.
    async fn thread(
        &self,
        conversation: &Conversation,
        channel_name: &str,
        thread_ts: String,
        messages: Vec<SlackMessage>,
    ) -> Result<Option<SlackThread>, SlackError> {
        let messages: Vec<SlackMessage> = messages
            .into_iter()
            .filter(SlackMessage::is_conversation)
            .collect();
        let Some(latest) = messages.last() else {
            return Ok(None);
        };
        let link_ts = if thread_ts.is_empty() {
            &latest.ts
        } else {
            &thread_ts
        };
        let permalink = self.permalink(&conversation.id, link_ts).await?;
        let ticket = messages::ticket(&messages, &self.project_prefixes());
        let (messages, skipped) =
            messages::most_recent(messages, MAX_MESSAGES, !thread_ts.is_empty());
        let user_ids: Vec<_> = messages
            .iter()
            .flat_map(|message| {
                message
                    .user
                    .as_deref()
                    .into_iter()
                    .chain(message.mentions())
            })
            .collect();
        let names = self.names(user_ids).await?;
        let messages = messages
            .into_iter()
            .map(|message| messages::message(message, &names, &self.user_id))
            .collect::<Result<_, _>>()?;
        Ok(Some(SlackThread {
            channel_id: conversation.id.clone(),
            channel_name: channel_name.to_owned(),
            kind: conversation.kind(),
            thread_ts,
            permalink,
            messages,
            ticket,
            skipped,
        }))
    }
}

/// Conversations the user is listed in but whose history the token cannot
/// read, such as a Slack Connect channel owned by another organization.
/// Skipping them keeps one such channel from failing the whole sync.
fn unreadable(error: &SlackError) -> bool {
    match error {
        SlackError::NotInChannel { .. } => true,
        SlackError::Api { code, .. } => {
            matches!(code.as_str(), "channel_not_found" | "access_denied")
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{ChannelKind, Message, Person, TicketKey},
        sources::slack::{
            Page,
            tests::{ME, client, fixture_json, ok_json, server},
        },
    };
    use claims::{assert_err, assert_ok};
    use rstest::rstest;
    use serde_json::{Value, json};
    use wiremock::{
        Mock, MockBuilder, MockServer,
        matchers::{header, method, path, query_param, query_param_is_missing},
    };

    const ME_NAME: &str = "sam";
    /// 2026-12-11T00:00:00Z
    const OLDEST: &str = "1796947200";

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
    fn channel_history_keeps_what_involves_the_user() {
        let plan = plan(false, history("history_channel.json"), ME);
        assert_eq!(timestamps(&plan.single), ["1796990400.000100"]);
        assert_eq!(plan.threads, ["1796979600.000400"]);
        assert_eq!(timestamps(&plan.conversation), [""; 0]);
    }

    #[test]
    fn dm_history_is_one_conversation_and_its_threads() {
        let plan = plan(true, history("history_dm.json"), ME);
        assert_eq!(
            timestamps(&plan.conversation),
            ["1796985000.000900", "1796988600.000800"]
        );
        assert_eq!(timestamps(&plan.single), [""; 0]);
        assert_eq!(plan.threads, [""; 0]);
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

    fn user(id: &str, display_name: &str) -> Value {
        json!({
            "ok": true,
            "user": { "id": id, "name": display_name, "profile": { "display_name": display_name } },
        })
    }

    fn permalink(channel: &str, ts: &str) -> String {
        format!(
            "https://northwind.slack.com/archives/{channel}/p{}",
            ts.replace('.', "")
        )
    }

    async fn mount_permalink(server: &MockServer, channel: &str, ts: &str) {
        let body = json!({ "ok": true, "channel": channel, "permalink": permalink(channel, ts) });
        Mock::given(path("/api/chat.getPermalink"))
            .and(query_param("channel", channel))
            .and(query_param("message_ts", ts))
            .respond_with(ok_json(&body))
            .expect(1)
            .mount(server)
            .await;
    }

    async fn mount_history(server: &MockServer, channel: &str, fixture: &str) {
        Mock::given(method("GET"))
            .and(path("/api/conversations.history"))
            .and(header("authorization", "Bearer xoxp-test-token"))
            .and(query_param("channel", channel))
            .and(query_param("oldest", OLDEST))
            .and(query_param("limit", "200"))
            .respond_with(ok_json(&fixture_json(fixture)))
            .expect(1)
            .mount(server)
            .await;
    }

    fn conversations() -> MockBuilder {
        Mock::given(method("GET"))
            .and(path("/api/users.conversations"))
            .and(header("authorization", "Bearer xoxp-test-token"))
            .and(query_param(
                "types",
                "public_channel,private_channel,mpim,im",
            ))
            .and(query_param("exclude_archived", "true"))
            .and(query_param("limit", "200"))
    }

    async fn mount_conversations(server: &MockServer) {
        conversations()
            .and(query_param_is_missing("cursor"))
            .respond_with(ok_json(&fixture_json("users_conversations_page_1.json")))
            .expect(1)
            .mount(server)
            .await;
        conversations()
            .and(query_param("cursor", "dGVhbTpDMEdST1VQ"))
            .respond_with(ok_json(&fixture_json("users_conversations_page_2.json")))
            .expect(1)
            .mount(server)
            .await;
    }

    async fn mount_users(server: &MockServer) {
        for (id, name) in [("U0ADA", "ada"), ("U0LIN", "lin"), (ME, ME_NAME)] {
            Mock::given(path("/api/users.info"))
                .and(query_param("user", id))
                .respond_with(ok_json(&user(id, name)))
                .expect(1)
                .mount(server)
                .await;
        }
    }

    fn person(id: &str, name: &str) -> Person {
        Person {
            id: id.to_owned(),
            name: name.to_owned(),
        }
    }

    fn sent(author: &Person, text: &str, at: &str) -> Message {
        Message {
            author: author.clone(),
            from_me: author.id == ME,
            text: text.to_owned(),
            at: at.parse().unwrap(),
            url: None,
            mentions_me: false,
        }
    }

    #[rstest]
    #[case::channel_not_found("channel_not_found", true)]
    #[case::access_denied("access_denied", true)]
    #[case::not_in_channel("not_in_channel", true)]
    #[case::rejected_token("invalid_auth", false)]
    #[tokio::test]
    async fn unreadable_conversations_are_skipped(
        #[future(awt)] server: MockServer,
        #[case] code: &str,
        #[case] skipped: bool,
    ) {
        mount_conversations(&server).await;
        Mock::given(path("/api/conversations.history"))
            .and(query_param("channel", "C0BILLING"))
            .respond_with(ok_json(&json!({ "ok": false, "error": code })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(path("/api/conversations.history"))
            .respond_with(ok_json(&fixture_json("history_empty.json")))
            .mount(&server)
            .await;

        let oldest = OLDEST.parse::<i64>().unwrap();
        let oldest = Timestamp::from_second(oldest).unwrap();
        let result = client(&server).threads_since(oldest).await;

        if skipped {
            assert_eq!(assert_ok!(result), []);
        } else {
            assert_err!(result);
        }
    }

    #[rstest]
    #[tokio::test]
    async fn threads_that_involve_the_user_are_read_with_names_and_links(
        #[future(awt)] server: MockServer,
    ) {
        mount_conversations(&server).await;
        mount_history(&server, "C0BILLING", "history_channel.json").await;
        mount_history(&server, "D0ADA", "history_dm.json").await;
        for quiet in ["G0INFRA", "C0MPDM", "C0RANDOM"] {
            mount_history(&server, quiet, "history_empty.json").await;
        }
        Mock::given(method("GET"))
            .and(path("/api/conversations.replies"))
            .and(query_param("channel", "C0BILLING"))
            .and(query_param("ts", "1796979600.000400"))
            .and(query_param("limit", "200"))
            .respond_with(ok_json(&fixture_json("replies_invoice_export.json")))
            .expect(1)
            .mount(&server)
            .await;
        mount_users(&server).await;
        mount_permalink(&server, "C0BILLING", "1796990400.000100").await;
        mount_permalink(&server, "C0BILLING", "1796979600.000400").await;
        mount_permalink(&server, "D0ADA", "1796988600.000800").await;

        let oldest = OLDEST.parse::<i64>().unwrap();
        let oldest = Timestamp::from_second(oldest).unwrap();
        let threads = assert_ok!(client(&server).threads_since(oldest).await);

        let ada = person("U0ADA", "ada");
        let lin = person("U0LIN", "lin");
        let me = person(ME, ME_NAME);
        let demo = |key: &str| TicketKey::parse(key);
        assert_eq!(
            threads,
            [
                SlackThread {
                    skipped: 0,
                    channel_id: "C0BILLING".to_owned(),
                    channel_name: "proj-billing".to_owned(),
                    kind: ChannelKind::Channel,
                    thread_ts: "1796990400.000100".to_owned(),
                    permalink: permalink("C0BILLING", "1796990400.000100"),
                    messages: vec![Message {
                        mentions_me: true,
                        ..sent(
                            &lin,
                            "@sam can you check the DEMO-42 export?",
                            "2026-12-11T12:00:00.0001Z"
                        )
                    }],
                    ticket: demo("DEMO-42"),
                },
                SlackThread {
                    skipped: 0,
                    channel_id: "C0BILLING".to_owned(),
                    channel_name: "proj-billing".to_owned(),
                    kind: ChannelKind::Channel,
                    thread_ts: "1796979600.000400".to_owned(),
                    permalink: permalink("C0BILLING", "1796979600.000400"),
                    messages: vec![
                        sent(
                            &ada,
                            "Invoice export fails on staging",
                            "2026-12-11T09:00:00.0004Z"
                        ),
                        sent(&me, "Looking, it is DEMO-57", "2026-12-11T09:10:00.0006Z"),
                        sent(&lin, "Thanks!", "2026-12-11T09:20:00.0007Z"),
                    ],
                    ticket: demo("DEMO-57"),
                },
                SlackThread {
                    skipped: 0,
                    channel_id: "D0ADA".to_owned(),
                    channel_name: "ada".to_owned(),
                    kind: ChannelKind::DirectMessage,
                    thread_ts: String::new(),
                    permalink: permalink("D0ADA", "1796988600.000800"),
                    messages: vec![
                        sent(&me, "Morning!", "2026-12-11T10:30:00.0009Z"),
                        sent(
                            &ada,
                            "Do you have a minute for DEMO-42?",
                            "2026-12-11T11:30:00.0008Z"
                        ),
                    ],
                    ticket: demo("DEMO-42"),
                },
            ]
        );
    }
}
