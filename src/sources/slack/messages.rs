//! Messages as `conversations.history` and `conversations.replies` return
//! them, and their mapping to [`Message`].

use crate::{
    domain::{Message, Person, TicketKey},
    sources::slack::{Page, ResponseMetadata, SlackError, error},
};
use serde::Deserialize;
use std::{collections::HashMap, mem};

/// A message with the fields tocca reads.
#[derive(Debug, Clone, Deserialize)]
pub struct SlackMessage {
    pub ts: String,
    #[serde(default)]
    pub text: String,
    /// The author, absent on some bot messages.
    pub user: Option<String>,
    bot_id: Option<String>,
    /// The name a bot or integration posted under.
    username: Option<String>,
    bot_profile: Option<BotProfile>,
    /// Absent on ordinary messages; set on joins, topic changes, deleted
    /// parents (`tombstone`), and other events.
    subtype: Option<String>,
    /// The parent's `ts`, on a thread's parent and on its replies.
    thread_ts: Option<String>,
    #[serde(default)]
    pub reply_count: u32,
    /// Who replied in the thread. It can be cut short, so
    /// `reply_users_count` may be larger, and it may hold bot ids.
    #[serde(default)]
    reply_users: Vec<String>,
    #[serde(default)]
    reply_users_count: usize,
    /// Forwarded messages and link previews.
    #[serde(default)]
    attachments: Vec<Attachment>,
    #[serde(default)]
    files: Vec<SlackFile>,
}

/// A forwarded message or link preview, with the fields tocca reads.
#[derive(Debug, Clone, Deserialize)]
struct Attachment {
    author_name: Option<String>,
    title: Option<String>,
    text: Option<String>,
    fallback: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct SlackFile {
    name: Option<String>,
    title: Option<String>,
    permalink: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct BotProfile {
    name: String,
}

impl SlackMessage {
    /// Whether someone wrote this, as opposed to an event such as a join, a
    /// topic change, or the placeholder left by a deleted parent.
    pub fn is_conversation(&self) -> bool {
        matches!(
            self.subtype.as_deref(),
            None | Some("thread_broadcast" | "bot_message" | "me_message" | "file_share")
        )
    }

    /// Whether `user_id` wrote this or is mentioned in it. Mentions of a
    /// user group, `@here`, or `@channel` do not count.
    pub fn involves(&self, user_id: &str) -> bool {
        self.user.as_deref() == Some(user_id)
            || self.text.split("<@").skip(1).any(|rest| {
                rest.strip_prefix(user_id)
                    .is_some_and(|after| after.starts_with(['>', '|']))
            })
    }

    /// User ids mentioned in the Slack text, including legacy labelled mentions.
    pub fn mentions(&self) -> impl Iterator<Item = &str> {
        self.text
            .split_inclusive('>')
            .filter_map(|segment| mention(segment).map(|(_, id)| id))
    }

    /// Whether the thread under this parent may involve `user_id`, judging by
    /// the parent alone. A cut-short `reply_users` list counts as maybe.
    pub fn may_involve_thread(&self, user_id: &str) -> bool {
        self.involves(user_id)
            || self.reply_users.iter().any(|id| id == user_id)
            || self.reply_users_count > self.reply_users.len()
    }

    /// What the message says. Forwarded messages and uploads leave `text`
    /// empty, so their attachments, or else their file links, stand in.
    fn take_body(&mut self) -> String {
        if !self.text.trim().is_empty() {
            return mem::take(&mut self.text);
        }
        let attachments = self
            .attachments
            .iter()
            .filter_map(|attachment| {
                let body = [&attachment.text, &attachment.title, &attachment.fallback]
                    .into_iter()
                    .flatten()
                    .find(|text| !text.trim().is_empty())?;
                Some(
                    attachment
                        .author_name
                        .as_ref()
                        .map_or_else(|| body.clone(), |author| format!("*{author}:*\n{body}")),
                )
            })
            .collect::<Vec<_>>();
        if !attachments.is_empty() {
            return attachments.join("\n\n");
        }
        self.files
            .iter()
            .filter_map(|file| {
                let name = file.title.as_ref().or(file.name.as_ref())?;
                Some(
                    file.permalink
                        .as_ref()
                        .map_or_else(|| name.clone(), |url| format!("<{url}|{name}>")),
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The parent's `ts` when this is a reply that was also sent to the
    /// channel, which is how replies show up in `conversations.history`.
    pub fn broadcast_parent(&self) -> Option<&str> {
        self.thread_ts
            .as_deref()
            .filter(|parent| *parent != self.ts)
    }
}

/// One page of `conversations.history` or `conversations.replies`.
#[derive(Debug, Deserialize)]
pub struct MessagePage {
    #[serde(default)]
    messages: Vec<SlackMessage>,
    response_metadata: Option<ResponseMetadata>,
}

impl Page for MessagePage {
    type Item = SlackMessage;

    fn into_parts(self) -> (Vec<SlackMessage>, Option<String>) {
        let cursor = self.response_metadata.map(|metadata| metadata.next_cursor);
        (self.messages, cursor)
    }
}

/// The first key of one of `projects` in `messages`, in order.
pub fn ticket(messages: &[SlackMessage], projects: &[&str]) -> Option<TicketKey> {
    messages
        .iter()
        .find_map(|message| TicketKey::find_in(&message.text, projects))
}

/// The last `count` of `messages`, oldest first. With `keep_root`, the first
/// message stays and the ones right after it are dropped instead, and their
/// number is returned; otherwise the returned number is zero.
pub fn most_recent(
    mut messages: Vec<SlackMessage>,
    count: usize,
    keep_root: bool,
) -> (Vec<SlackMessage>, usize) {
    let excess = messages.len().saturating_sub(count);
    if !keep_root || excess == 0 || count == 0 {
        return (messages.split_off(excess), 0);
    }
    let mut replies = messages.split_off(excess.saturating_add(1));
    messages.truncate(1);
    messages.append(&mut replies);
    (messages, excess)
}

fn mention(segment: &str) -> Option<(&str, &str)> {
    let (before, wrapped) = segment.strip_suffix('>')?.rsplit_once("<@")?;
    let (id, _) = wrapped.split_once('|').unwrap_or((wrapped, ""));
    if !id.starts_with(['U', 'W'])
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    {
        return None;
    }
    Some((before, id))
}

fn render_mentions(text: String, names: &HashMap<String, String>) -> String {
    if !text.contains("<@") {
        return text;
    }
    let mut rendered = String::with_capacity(text.len());
    for segment in text.split_inclusive('>') {
        if let Some((before, id)) = mention(segment)
            && let Some(name) = names.get(id)
        {
            rendered.push_str(before);
            rendered.push('@');
            rendered.push_str(name);
        } else {
            rendered.push_str(segment);
        }
    }
    rendered
}

/// Maps a message, using `names` for authors and direct user mentions.
/// A bot without a user id is named as it posted.
pub fn message(
    mut message: SlackMessage,
    names: &HashMap<String, String>,
    me: &str,
) -> Result<Message, SlackError> {
    let at = error::timestamp(&message.ts)?;
    let from_me = message.user.as_deref() == Some(me);
    let mentions_me = !from_me && message.involves(me);
    let text = message.take_body();
    let author = if let Some(id) = message.user {
        let name = names.get(&id).cloned().unwrap_or_else(|| id.clone());
        Person { id, name }
    } else {
        let id = message.bot_id.unwrap_or_default();
        let name = message
            .bot_profile
            .map(|profile| profile.name)
            .or(message.username)
            .unwrap_or_else(|| id.clone());
        Person { id, name }
    };
    Ok(Message {
        author,
        from_me,
        text: render_mentions(text, names),
        at,
        url: None,
        mentions_me,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_none, assert_ok, assert_some_eq};
    use rstest::rstest;
    use serde_json::{Value, json};

    fn parse(value: Value) -> SlackMessage {
        serde_json::from_value(value).unwrap()
    }

    fn text(text: &str) -> SlackMessage {
        parse(
            json!({ "type": "message", "user": "U0LIN", "text": text, "ts": "1796983200.000100" }),
        )
    }

    #[rstest]
    #[case::author(json!({ "user": "U0ME", "text": "hi" }), true)]
    #[case::mention(json!({ "user": "U0LIN", "text": "<@U0ME> ping" }), true)]
    #[case::labelled_mention(json!({ "user": "U0LIN", "text": "<@U0ME|sam> ping" }), true)]
    #[case::someone_else(json!({ "user": "U0LIN", "text": "<@U0MEX> ping" }), false)]
    #[case::here(json!({ "user": "U0LIN", "text": "<!here> ping" }), false)]
    fn involvement_is_authorship_or_a_direct_mention(
        #[case] mut value: Value,
        #[case] expected: bool,
    ) {
        value["ts"] = json!("1796983200.000100");
        assert_eq!(parse(value).involves("U0ME"), expected);
    }

    #[rstest]
    #[case::replied(json!(["U0LIN", "U0ME"]), 2, true)]
    #[case::cut_short(json!(["U0LIN"]), 6, true)]
    #[case::not_among_repliers(json!(["U0LIN", "U0ADA"]), 2, false)]
    fn threads_may_involve_the_user_through_their_replies(
        #[case] reply_users: Value,
        #[case] reply_users_count: usize,
        #[case] expected: bool,
    ) {
        let parent = parse(json!({
            "user": "U0ADA",
            "text": "Release notes?",
            "ts": "1796983200.000100",
            "thread_ts": "1796983200.000100",
            "reply_count": 4,
            "reply_users": reply_users,
            "reply_users_count": reply_users_count,
        }));
        assert_eq!(parent.may_involve_thread("U0ME"), expected);
        assert_none!(parent.broadcast_parent());
    }

    #[rstest]
    #[case::plain(None, true)]
    #[case::broadcast(Some("thread_broadcast"), true)]
    #[case::bot(Some("bot_message"), true)]
    #[case::join(Some("channel_join"), false)]
    #[case::deleted_parent(Some("tombstone"), false)]
    fn events_are_not_conversation(#[case] subtype: Option<&str>, #[case] expected: bool) {
        let message = parse(json!({ "subtype": subtype, "text": "x", "ts": "1796983200.000100" }));
        assert_eq!(message.is_conversation(), expected);
    }

    #[rstest]
    #[case::text(json!({ "text": "Deployed" }), "Deployed")]
    #[case::forwarded(
        json!({ "text": "", "attachments": [{ "is_share": true, "author_name": "Ada", "text": "Tables removed", "fallback": "[Ada] Tables removed" }] }),
        "*Ada:*\nTables removed"
    )]
    #[case::preview_without_text(
        json!({ "text": "", "attachments": [{ "title": "Release notes", "fallback": "Release notes" }] }),
        "Release notes"
    )]
    #[case::upload(
        json!({ "text": "", "files": [{ "name": "a.png", "title": "Tower plan", "permalink": "https://example.test/f/1" }] }),
        "<https://example.test/f/1|Tower plan>"
    )]
    fn messages_without_text_show_what_they_carry(
        #[case] mut value: Value,
        #[case] expected: &str,
    ) {
        value["user"] = json!("U0LIN");
        value["ts"] = json!("1796983200.000100");
        let message = assert_ok!(message(parse(value), &HashMap::new(), "U0ME"));
        assert_eq!(message.text, expected);
    }

    #[test]
    fn broadcast_replies_name_their_parent() {
        let reply = parse(json!({
            "subtype": "thread_broadcast",
            "user": "U0LIN",
            "text": "Fixed, see thread",
            "ts": "1796986800.000200",
            "thread_ts": "1796979600.000400",
        }));
        assert_some_eq!(reply.broadcast_parent(), "1796979600.000400");
    }

    #[test]
    fn the_first_ticket_in_order_wins() {
        let messages = [
            text("no key here"),
            text("see demo-57"),
            text("and DEMO-42"),
        ];
        assert_some_eq!(
            ticket(&messages, &["DEMO"]).map(|key| key.to_string()),
            "DEMO-57".to_owned()
        );
    }

    #[rstest]
    #[case::fewer(2, false, &["0", "1"], 0)]
    #[case::more(7, false, &["2", "3", "4", "5", "6"], 0)]
    #[case::fewer_with_root(2, true, &["0", "1"], 0)]
    #[case::more_with_root(7, true, &["0", "3", "4", "5", "6"], 2)]
    fn most_recent_keeps_the_newest(
        #[case] total: usize,
        #[case] keep_root: bool,
        #[case] expected: &[&str],
        #[case] expected_skipped: usize,
    ) {
        let messages = (0..total).map(|i| text(&i.to_string())).collect::<Vec<_>>();
        let (kept, skipped) = most_recent(messages, 5, keep_root);
        let texts = kept
            .iter()
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(texts, expected);
        assert_eq!(skipped, expected_skipped);
    }

    #[rstest]
    #[case::profile(json!({ "bot_id": "B0CI", "bot_profile": { "name": "CI" }, "username": "ci-bot" }), "CI")]
    #[case::username(json!({ "bot_id": "B0CI", "username": "ci-bot" }), "ci-bot")]
    #[case::nothing(json!({ "bot_id": "B0CI" }), "B0CI")]
    fn bots_are_named_as_they_posted(#[case] mut value: Value, #[case] name: &str) {
        value["subtype"] = json!("bot_message");
        value["text"] = json!("Build passed");
        value["ts"] = json!("1796983200.000100");
        let mapped = assert_ok!(message(parse(value), &HashMap::new(), "U0ME"));
        assert_eq!(
            mapped.author,
            Person {
                id: "B0CI".to_owned(),
                name: name.to_owned()
            }
        );
        assert!(!mapped.from_me);
    }

    #[test]
    fn users_are_named_from_the_resolved_names() {
        let names = HashMap::from([("U0ME".to_owned(), "sam".to_owned())]);
        let raw = parse(json!({ "user": "U0ME", "text": "On it", "ts": "1796983200.000100" }));
        let mapped = assert_ok!(message(raw, &names, "U0ME"));
        assert_eq!(
            mapped,
            Message {
                author: Person {
                    id: "U0ME".to_owned(),
                    name: "sam".to_owned()
                },
                from_me: true,
                text: "On it".to_owned(),
                at: "2026-12-11T10:00:00.0001Z".parse().unwrap(),
                url: None,
                mentions_me: false,
            }
        );
    }

    #[rstest]
    #[case::mention_by_someone_else("U0LIN", "<@U0ME> can you look?", true)]
    #[case::own_mention("U0ME", "note to self <@U0ME>", false)]
    #[case::channel_ping("U0LIN", "<!channel> deploy at 3", false)]
    fn only_others_mentioning_the_user_flag_a_message(
        #[case] author: &str,
        #[case] body: &str,
        #[case] expected: bool,
    ) {
        let raw = parse(json!({ "user": author, "text": body, "ts": "1796983200.000100" }));
        let mapped = assert_ok!(message(raw, &HashMap::new(), "U0ME"));
        assert_eq!(mapped.mentions_me, expected);
    }
}
