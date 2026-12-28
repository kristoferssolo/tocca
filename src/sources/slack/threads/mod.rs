//! Threads and DM messages from the lookback window that involve the user.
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

mod plan;

use crate::{
    domain::{ChannelKind, SlackThread},
    sources::slack::{
        PAGE_SIZE, SlackClient, SlackError,
        conversations::{self, Conversation, ConversationPage},
        error,
        messages::{self, MessagePage, SlackMessage},
        review::SharedPullRequests,
        threads::plan::{Plan, dm_roots, plan},
    },
};
use dioxus::logger::tracing::debug;
use jiff::Timestamp;
use tokio::try_join;

const REPLIES: &str = "conversations.replies";

/// The name the Jira app posts under
const JIRA_APP: &str = "Jira";

/// How many of a thread's most recent messages a [`SlackThread`] keeps.
const MAX_MESSAGES: usize = 20;

impl SlackClient {
    #[cfg(test)]
    async fn threads_since(&self, oldest: Timestamp) -> Result<Vec<SlackThread>, SlackError> {
        let (threads, _) = self.threads_and_shared_since(oldest, None).await?;
        Ok(threads)
    }

    #[cfg(feature = "sync")]
    pub(super) async fn threads_and_shared_pull_requests(
        &self,
        review_channel_id: &str,
    ) -> Result<(Vec<SlackThread>, SharedPullRequests), SlackError> {
        let oldest = self.oldest();
        let (threads, shared) = self
            .threads_and_shared_since(oldest, Some(review_channel_id))
            .await?;
        let shared = match shared {
            Some(shared) => shared,
            None => self.shared_since(review_channel_id, oldest).await?,
        };
        Ok((threads, shared))
    }

    async fn fetch_readable_history(
        &self,
        channel_id: &str,
        oldest: Timestamp,
    ) -> Result<Option<Vec<SlackMessage>>, SlackError> {
        match self.history(channel_id, oldest).await {
            Ok(history) => Ok(Some(history)),
            Err(error) if unreadable(&error) => {
                // Every poll asks again, so this stays out of the default log
                debug!(
                    failure = %error.failure_kind(),
                    "Skipping an unreadable Slack conversation"
                );
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    async fn threads_and_shared_since(
        &self,
        oldest: Timestamp,
        review_channel_id: Option<&str>,
    ) -> Result<(Vec<SlackThread>, Option<SharedPullRequests>), SlackError> {
        let query = [
            ("types", conversations::TYPES),
            ("exclude_archived", "true"),
            ("limit", PAGE_SIZE),
        ];
        let conversations = self
            .get_all::<ConversationPage>(conversations::METHOD, &query)
            .await?;
        let projects = self.project_prefixes();
        // An excluded review channel is still read for its posts, through the
        // caller's fallback for a channel not listed here.
        let included = conversations
            .iter()
            .filter(|conversation| !conversation.is_listed_in(&self.excluded))
            .collect::<Vec<_>>();
        let mut histories = Vec::with_capacity(included.len());
        let (chunks, remainder) = included.as_chunks::<4>();
        for &[a, b, c, d] in chunks {
            let (ha, hb, hc, hd) = try_join!(
                self.fetch_readable_history(&a.id, oldest),
                self.fetch_readable_history(&b.id, oldest),
                self.fetch_readable_history(&c.id, oldest),
                self.fetch_readable_history(&d.id, oldest),
            )?;
            histories.extend([(a, ha), (b, hb), (c, hc), (d, hd)]);
        }
        for &conversation in remainder {
            histories.push((
                conversation,
                self.fetch_readable_history(&conversation.id, oldest)
                    .await?,
            ));
        }

        let mut threads = Vec::new();
        let mut shared = None;
        for (conversation, history) in histories {
            let Some(history) = history else {
                continue;
            };
            if review_channel_id == Some(conversation.id.as_str()) {
                shared = Some(SharedPullRequests::from_messages(&history)?);
            }
            if !history.is_empty() {
                threads.extend(
                    self.conversation_threads(conversation, history, &projects)
                        .await?,
                );
            }
        }
        Ok((threads, shared))
    }

    async fn fetch_replies(
        &self,
        channel_id: &str,
        parent: &str,
    ) -> Result<Vec<SlackMessage>, SlackError> {
        let query = [
            ("channel", channel_id),
            ("ts", parent),
            ("limit", PAGE_SIZE),
        ];
        self.get_all::<MessagePage>(REPLIES, &query).await
    }

    async fn conversation_threads(
        &self,
        conversation: &Conversation,
        mut history: Vec<SlackMessage>,
        projects: &[&str],
    ) -> Result<Vec<SlackThread>, SlackError> {
        let other_person = match &conversation.user {
            Some(user) if conversation.is_direct() => Some(self.name(user).await?),
            _ => None,
        };
        let channel_name = conversation.display_name(other_person);
        let direct_message = conversation.kind() == ChannelKind::DirectMessage;
        // Checked only now because a DM's name takes a request to look up,
        // which quiet DMs never need.
        if direct_message && conversations::lists(&self.excluded, &channel_name) {
            return Ok(Vec::new());
        }
        // The ticket itself shows what the Jira app reports, so its messages
        // never start or join a conversation.
        let jira_app = direct_message && channel_name == JIRA_APP;
        if jira_app {
            history.retain(|message| !message.is_from_bot());
        }
        let Plan {
            top_level,
            single,
            threads: parents,
        } = plan(conversation.is_direct(), history, &self.user_id);
        let mut threads = Vec::new();
        let roots = dm_roots(top_level, &self.user_id, projects);
        for messages in roots
            .into_iter()
            .chain(single.into_iter().map(|message| vec![message]))
        {
            let Some(thread_ts) = messages.first().map(|root| root.ts.clone()) else {
                continue;
            };
            threads.extend(
                self.thread(conversation, &channel_name, thread_ts, messages, projects)
                    .await?,
            );
        }
        let mut reply_batches = Vec::with_capacity(parents.len());
        let (chunks, remainder) = parents.as_chunks::<4>();
        for [a, b, c, d] in chunks {
            let (ra, rb, rc, rd) = try_join!(
                self.fetch_replies(&conversation.id, a),
                self.fetch_replies(&conversation.id, b),
                self.fetch_replies(&conversation.id, c),
                self.fetch_replies(&conversation.id, d),
            )?;
            reply_batches.extend([
                (a.as_str(), ra),
                (b.as_str(), rb),
                (c.as_str(), rc),
                (d.as_str(), rd),
            ]);
        }
        for parent in remainder {
            reply_batches.push((
                parent.as_str(),
                self.fetch_replies(&conversation.id, parent).await?,
            ));
        }
        for (parent, mut replies) in reply_batches {
            if jira_app {
                replies.retain(|message| !message.is_from_bot());
            }
            let involved = conversation.is_direct()
                || replies
                    .iter()
                    .any(|reply| reply.is_conversation() && reply.involves(&self.user_id));
            if involved {
                threads.extend(
                    self.thread(
                        conversation,
                        &channel_name,
                        parent.to_owned(),
                        replies,
                        projects,
                    )
                    .await?,
                );
            }
        }
        Ok(threads)
    }

    /// Maps `messages`, oldest first, to the thread rooted at `thread_ts`.
    /// `None` when no message is one someone wrote.
    async fn thread(
        &self,
        conversation: &Conversation,
        channel_name: &str,
        thread_ts: String,
        messages: Vec<SlackMessage>,
        projects: &[&str],
    ) -> Result<Option<SlackThread>, SlackError> {
        let messages = messages
            .into_iter()
            .filter(SlackMessage::is_conversation)
            .collect::<Vec<_>>();
        if messages.is_empty() {
            return Ok(None);
        }
        let kind = conversation.kind();
        let ticket = messages::ticket(&messages, projects);
        // A mention must still release Settle or Done after it leaves the visible replies.
        let skipped_mention_at = if kind == ChannelKind::Channel {
            messages
                .iter()
                .skip(1)
                .take(messages.len().saturating_sub(MAX_MESSAGES))
                .rfind(|message| {
                    message.user.as_deref() != Some(&self.user_id)
                        && message.involves(&self.user_id)
                })
                .map(|message| error::timestamp(&message.ts))
                .transpose()?
        } else {
            None
        };
        let (messages, skipped) = messages::most_recent(messages, MAX_MESSAGES, true);
        let user_ids = messages
            .iter()
            .flat_map(|message| {
                message
                    .user
                    .as_deref()
                    .into_iter()
                    .chain(message.mentions())
            })
            .collect::<Vec<_>>();
        let (permalink, names) = tokio::try_join!(
            self.permalink(&conversation.id, &thread_ts),
            self.names(user_ids)
        )?;
        let messages = messages
            .into_iter()
            .map(|message| messages::message(message, &names, &self.user_id))
            .collect::<Result<_, SlackError>>()?;
        Ok(Some(SlackThread {
            channel_id: conversation.id.clone(),
            channel_name: channel_name.to_owned(),
            kind,
            thread_ts,
            permalink,
            messages,
            ticket,
            skipped,
            skipped_mention_at,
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
        domain::{Message, Person, TicketKey},
        sources::slack::tests::{ME, client, fixture_json, ok_json, server},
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

    fn message(value: Value) -> SlackMessage {
        serde_json::from_value(value).unwrap()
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
    #[case::jira_bot(
        json!({ "is_im": true, "user": "U0JIRA" }),
        json!({ "user": "U0JIRA", "bot_id": "B0JIRA" }),
        "Ann mentioned you in a comment on DEMO-42 Export totals",
        &[],
        false
    )]
    #[case::person_named_jira(
        json!({ "is_im": true, "user": "U0JIRA" }),
        json!({ "user": "U0JIRA" }),
        "Ann mentioned you in a comment on DEMO-42 Export totals",
        &[],
        true
    )]
    #[case::excluded_by_name(
        json!({ "is_im": true, "user": "U0JIRA" }),
        json!({ "user": "U0JIRA" }),
        "Ann mentioned you in a comment on DEMO-42 Export totals",
        &["jira"],
        false
    )]
    #[case::group(
        json!({ "is_mpim": true, "name": "mpdm-sam--ada-1" }),
        json!({ "user": "U0JIRA", "bot_id": "B0JIRA" }),
        "Ann mentioned you in a comment on DEMO-42 Export totals",
        &["D0JIRA", "Jira"],
        true
    )]
    #[tokio::test]
    async fn jira_app_and_excluded_direct_messages_are_ignored(
        #[future(awt)] server: MockServer,
        #[case] mut conversation: Value,
        #[case] mut notice: Value,
        #[case] fallback: &str,
        #[case] excluded: &[&str],
        #[case] kept: bool,
    ) {
        let ts = "1796988600.000800";
        conversation["id"] = json!("D0JIRA");
        notice["text"] = json!("");
        notice["attachments"] = json!([{ "fallback": fallback }]);
        notice["ts"] = json!(ts);
        conversations()
            .respond_with(ok_json(&json!({ "ok": true, "channels": [conversation] })))
            .mount(&server)
            .await;
        Mock::given(path("/api/conversations.history"))
            .respond_with(ok_json(&json!({ "ok": true, "messages": [notice] })))
            .mount(&server)
            .await;
        Mock::given(path("/api/users.info"))
            .respond_with(ok_json(&user("U0JIRA", "Jira")))
            .mount(&server)
            .await;
        if kept {
            mount_permalink(&server, "D0JIRA", ts).await;
        }

        let oldest = assert_ok!(Timestamp::from_second(0));
        let client = client(&server).excluding(excluded.iter().map(ToString::to_string).collect());
        let threads = assert_ok!(client.threads_since(oldest).await);

        let texts = threads
            .iter()
            .flat_map(|thread| &thread.messages)
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>();
        let expected: &[&str] = if kept { &[fallback] } else { &[] };
        assert_eq!(texts, expected);
    }

    #[rstest]
    #[tokio::test]
    async fn jira_app_replies_in_a_thread_of_its_direct_message_are_ignored(
        #[future(awt)] server: MockServer,
    ) {
        let root = "1796988600.000800";
        let mine = json!({
            "user": ME,
            "text": "Muting these",
            "ts": root,
            "thread_ts": root,
            "reply_count": 1,
            "reply_users": ["U0JIRA"],
            "reply_users_count": 1,
        });
        let reply = json!({
            "user": "U0JIRA",
            "bot_id": "B0JIRA",
            "text": "Ann mentioned you in a comment on DEMO-42 Export totals",
            "ts": "1796988601.000800",
            "thread_ts": root,
        });
        conversations()
            .respond_with(ok_json(&json!({
                "ok": true,
                "channels": [{ "id": "D0JIRA", "is_im": true, "user": "U0JIRA" }],
            })))
            .mount(&server)
            .await;
        Mock::given(path("/api/conversations.history"))
            .respond_with(ok_json(&json!({ "ok": true, "messages": [mine] })))
            .mount(&server)
            .await;
        Mock::given(path("/api/conversations.replies"))
            .respond_with(ok_json(&json!({ "ok": true, "messages": [mine, reply] })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(path("/api/users.info"))
            .respond_with(ok_json(&user("U0JIRA", "Jira")))
            .mount(&server)
            .await;
        mount_permalink(&server, "D0JIRA", root).await;

        let oldest = assert_ok!(Timestamp::from_second(0));
        let threads = assert_ok!(client(&server).threads_since(oldest).await);

        let texts = threads
            .iter()
            .flat_map(|thread| &thread.messages)
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(texts, ["Muting these"]);
    }

    #[rstest]
    #[tokio::test]
    async fn a_direct_mention_survives_trimming_a_busy_channel(#[future(awt)] server: MockServer) {
        let root = "1796983200.000100";
        let conversation =
            serde_json::from_value(json!({"id": "C0BILLING", "name": "billing"})).unwrap();
        mount_permalink(&server, "C0BILLING", root).await;
        Mock::given(path("/api/users.info"))
            .respond_with(ok_json(&user("U0ADA", "ada")))
            .mount(&server)
            .await;
        let mut messages = vec![
            message(json!({"ts": root, "user": "U0ADA", "text": "Invoices"})),
            message(
                json!({"ts": "1796983201.000100", "user": "U0ADA", "text": format!("<@{ME}> check?")}),
            ),
            message(json!({"ts": "1796983202.000100", "user": ME, "text": "On it"})),
        ];
        messages.extend((1..MAX_MESSAGES).map(|i| {
            message(
                json!({"ts": format!("17969833{i:02}.000100"), "user": "U0ADA", "text": "Update"}),
            )
        }));
        let thread = client(&server)
            .thread(&conversation, "billing", root.to_owned(), messages, &[])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(thread.skipped, 2);
        assert_eq!(
            thread.skipped_mention_at,
            Some("2026-12-11T10:00:01.000100Z".parse().unwrap())
        );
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
        mount_permalink(&server, "D0ADA", "1796985000.000900").await;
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
                    skipped_mention_at: None,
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
                    skipped_mention_at: None,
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
                    skipped_mention_at: None,
                    channel_id: "D0ADA".to_owned(),
                    channel_name: "ada".to_owned(),
                    kind: ChannelKind::DirectMessage,
                    thread_ts: "1796985000.000900".to_owned(),
                    permalink: permalink("D0ADA", "1796985000.000900"),
                    messages: vec![sent(&me, "Morning!", "2026-12-11T10:30:00.0009Z")],
                    ticket: None,
                },
                SlackThread {
                    skipped: 0,
                    skipped_mention_at: None,
                    channel_id: "D0ADA".to_owned(),
                    channel_name: "ada".to_owned(),
                    kind: ChannelKind::DirectMessage,
                    thread_ts: "1796988600.000800".to_owned(),
                    permalink: permalink("D0ADA", "1796988600.000800"),
                    messages: vec![sent(
                        &ada,
                        "Do you have a minute for DEMO-42?",
                        "2026-12-11T11:30:00.0008Z"
                    )],
                    ticket: demo("DEMO-42"),
                },
            ]
        );
    }
}
