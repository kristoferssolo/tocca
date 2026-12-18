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
#[case::jira_update(
    json!({ "is_im": true, "user": "U0JIRA" }),
    json!({ "user": "U0JIRA", "bot_id": "B0JIRA" }),
    "Ann transitioned DEMO-42 Export totals from Review ⟶ Done",
    false
)]
#[case::jira_mention(
    json!({ "is_im": true, "user": "U0JIRA" }),
    json!({ "user": "U0JIRA", "bot_id": "B0JIRA" }),
    "Ann mentioned you in a comment on DEMO-42 Export totals",
    false
)]
#[case::jira_assignment(
    json!({ "is_im": true, "user": "U0JIRA" }),
    json!({ "user": "U0JIRA", "bot_id": "B0JIRA" }),
    "Ann assigned DEMO-42 Export totals from Unassigned ⟶ you",
    false
)]
#[case::person_named_jira(
    json!({ "is_im": true, "user": "U0JIRA" }),
    json!({ "user": "U0JIRA" }),
    "Ann mentioned you in a comment on DEMO-42 Export totals",
    true
)]
#[case::group(
    json!({ "is_mpim": true, "name": "mpdm-sam--ada-1" }),
    json!({ "user": "U0JIRA", "bot_id": "B0JIRA" }),
    "Ann mentioned you in a comment on DEMO-42 Export totals",
    true
)]
#[tokio::test]
async fn direct_messages_from_the_jira_app_are_ignored(
    #[future(awt)] server: MockServer,
    #[case] mut conversation: Value,
    #[case] mut notice: Value,
    #[case] fallback: &str,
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
    let threads = assert_ok!(client(&server).threads_since(oldest).await);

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
        message(json!({"ts": format!("17969833{i:02}.000100"), "user": "U0ADA", "text": "Update"}))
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
