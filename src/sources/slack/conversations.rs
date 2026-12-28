//! The user's conversations, as `users.conversations` lists them.

use crate::{
    domain::ChannelKind,
    sources::slack::{Page, ResponseMetadata, error::SlackPayload},
};
use serde::Deserialize;

pub const METHOD: &str = "users.conversations";

/// Every kind of conversation the token's scopes can read.
pub const TYPES: &str = "public_channel,private_channel,mpim,im";

/// A conversation the user is a member of.
#[derive(Debug, Clone, Deserialize)]
pub struct Conversation {
    pub id: String,
    /// Absent on DMs. A group DM's name lists its members' handles, such as
    /// `mpdm-ada--lin--sam-1`.
    name: Option<String>,
    #[serde(default)]
    is_im: bool,
    #[serde(default)]
    is_mpim: bool,
    /// The other person in a DM.
    pub user: Option<String>,
}

impl Conversation {
    /// Public and private channels are [`ChannelKind::Channel`]; group DMs
    /// are [`ChannelKind::Group`].
    pub const fn kind(&self) -> ChannelKind {
        if self.is_im {
            ChannelKind::DirectMessage
        } else if self.is_mpim {
            ChannelKind::Group
        } else {
            ChannelKind::Channel
        }
    }

    /// Whether every message in it is addressed to the user: a DM or a group
    /// DM.
    pub const fn is_direct(&self) -> bool {
        self.is_im || self.is_mpim
    }

    /// Whether `entries`, which are expected to be lowercased, list it by id
    /// or channel name. Group DMs never are. Slack sends no name for a DM, so
    /// the caller checks the other person's with [`lists`].
    pub fn is_listed_in(&self, entries: &[String]) -> bool {
        !self.is_mpim
            && (lists(entries, &self.id)
                || self
                    .name
                    .as_deref()
                    .is_some_and(|name| lists(entries, name)))
    }

    /// The name to show: the channel name, the group DM's handles, or, for a
    /// DM, `other_person` when the caller resolved it.
    pub fn display_name(&self, other_person: Option<String>) -> String {
        let fallback = || self.user.clone().unwrap_or_else(|| self.id.clone());
        match (self.kind(), &self.name) {
            (ChannelKind::DirectMessage, _) => other_person.unwrap_or_else(fallback),
            (ChannelKind::Group, Some(name)) => group_name(name),
            (_, Some(name)) => name.clone(),
            (_, None) => self.id.clone(),
        }
    }
}

/// Whether `entries`, which are expected to be lowercased, contain `value` in
/// any case
pub fn lists(entries: &[String], value: &str) -> bool {
    let value = value.to_lowercase();
    entries.contains(&value)
}

/// Turns `mpdm-ada--lin--sam-1` into `ada, lin, sam`. A name without that
/// shape is kept as it is.
fn group_name(name: &str) -> String {
    name.strip_prefix("mpdm-")
        .and_then(|handles| handles.rsplit_once('-'))
        .map_or_else(
            || name.to_owned(),
            |(handles, _)| handles.replace("--", ", "),
        )
}

/// One page of `users.conversations`.
#[derive(Debug, Deserialize)]
pub struct ConversationPage {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    channels: Vec<Conversation>,
    response_metadata: Option<ResponseMetadata>,
}

impl SlackPayload for ConversationPage {
    fn is_ok(&self) -> bool {
        self.ok
    }
}

impl Page for ConversationPage {
    type Item = Conversation;

    fn into_parts(self) -> (Vec<Conversation>, Option<String>) {
        let cursor = self.response_metadata.map(|metadata| metadata.next_cursor);
        (self.channels, cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    const PAGE_1: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/slack/users_conversations_page_1.json"
    ));

    fn conversations() -> Vec<Conversation> {
        let page: ConversationPage = serde_json::from_str(PAGE_1).unwrap();
        let (conversations, cursor) = page.into_parts();
        assert_eq!(cursor.as_deref(), Some("dGVhbTpDMEdST1VQ"));
        conversations
    }

    #[rstest]
    #[case::name(&["Proj-Billing"], &["C0BILLING"])]
    #[case::private_channel_id(&["G0INFRA"], &["G0INFRA"])]
    #[case::part_of_a_name(&["billing", "infra"], &[])]
    #[case::direct_message_id(&["d0ada"], &["D0ADA"])]
    #[case::group(&["C0MPDM", "mpdm-ada--lin--sam-1"], &[])]
    fn channels_and_direct_messages_are_listed_but_groups_are_not(
        #[case] entries: &[&str],
        #[case] expected: &[&str],
    ) {
        let entries = entries
            .iter()
            .map(|entry| entry.to_lowercase())
            .collect::<Vec<_>>();
        let conversations = conversations();
        let listed = conversations
            .iter()
            .filter(|conversation| conversation.is_listed_in(&entries))
            .map(|conversation| conversation.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(listed, expected);
    }

    #[test]
    fn conversations_map_to_kinds_and_names() {
        let mapped = conversations()
            .iter()
            .map(|conversation| {
                (
                    conversation.id.clone(),
                    conversation.kind(),
                    conversation.is_direct(),
                    conversation.display_name(None),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            mapped,
            [
                (
                    "C0BILLING".to_owned(),
                    ChannelKind::Channel,
                    false,
                    "proj-billing".to_owned()
                ),
                (
                    "G0INFRA".to_owned(),
                    ChannelKind::Channel,
                    false,
                    "infra-private".to_owned()
                ),
                (
                    "D0ADA".to_owned(),
                    ChannelKind::DirectMessage,
                    true,
                    "U0ADA".to_owned()
                ),
                (
                    "C0MPDM".to_owned(),
                    ChannelKind::Group,
                    true,
                    "ada, lin, sam".to_owned()
                ),
            ]
        );
    }

    #[rstest]
    #[case::dotted_handle("mpdm-mr.banks--ada-1", "mr.banks, ada")]
    #[case::other_shape("weekend-plans", "weekend-plans")]
    fn group_names_list_the_handles(#[case] name: &str, #[case] expected: &str) {
        assert_eq!(group_name(name), expected);
    }
}
