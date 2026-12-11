//! The user's conversations, as `users.conversations` lists them.

use serde::Deserialize;

use crate::{
    domain::ChannelKind,
    sources::slack::{Page, ResponseMetadata},
};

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
    channels: Vec<Conversation>,
    response_metadata: Option<ResponseMetadata>,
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
    use rstest::rstest;

    use super::*;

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

    #[test]
    fn conversations_map_to_kinds_and_names() {
        let mapped: Vec<(String, ChannelKind, bool, String)> = conversations()
            .iter()
            .map(|conversation| {
                (
                    conversation.id.clone(),
                    conversation.kind(),
                    conversation.is_direct(),
                    conversation.display_name(None),
                )
            })
            .collect();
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

    #[test]
    fn direct_messages_are_named_after_the_other_person() {
        let dm = conversations().swap_remove(2);
        assert_eq!(dm.display_name(Some("ada".to_owned())), "ada");
    }

    #[rstest]
    #[case::handles("mpdm-ada--lin--sam-1", "ada, lin, sam")]
    #[case::dotted_handle("mpdm-mr.banks--ada-1", "mr.banks, ada")]
    #[case::other_shape("weekend-plans", "weekend-plans")]
    fn group_names_list_the_handles(#[case] name: &str, #[case] expected: &str) {
        assert_eq!(group_name(name), expected);
    }
}
