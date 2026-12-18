use crate::domain::{Message, TicketKey, is_zero};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::ops::Not;

/// The Jira link type a ticket the user adds is linked with, when they ask
pub const RELATES: &str = "Relates";

/// Jira's status category, which stays stable when status names change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StatusCategory {
    ToDo,
    InProgress,
    Done,
}

/// A Jira issue assigned to the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub key: TicketKey,
    pub summary: String,
    /// Status name as Jira shows it, such as `In review`.
    pub status: String,
    pub category: StatusCategory,
    pub url: String,
    pub updated_at: Timestamp,
    #[serde(default, skip_serializing_if = "Discussion::is_empty")]
    pub discussion: Discussion,
    /// Parent, children, and links to other tickets. Cached tickets from
    /// before relations were read have none.
    #[serde(default, skip_serializing_if = "Relations::is_empty")]
    pub relations: Relations,
    /// Assigned to someone else or to no one, which only a ticket the user
    /// added by hand can be. It asks nothing of the user unless a comment
    /// mentions them.
    #[serde(default, skip_serializing_if = "Not::not")]
    pub not_mine: bool,
    /// Why Jira did not return a ticket the user added, such as a key that
    /// does not exist or that the account may not see. The other fields are
    /// then placeholders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

impl Ticket {
    /// Whether Start moves this ticket to the start status in Jira: the
    /// user's own ticket that is still to do. A ticket added by hand that is
    /// assigned to someone else stays where it is.
    #[must_use]
    pub fn moves_on_start(&self) -> bool {
        self.category == StatusCategory::ToDo && !self.not_mine
    }

    /// Links in which another ticket blocks this one and is not done yet.
    pub fn unresolved_blockers(&self) -> impl Iterator<Item = &TicketLink> {
        self.relations
            .links
            .iter()
            .filter(|link| link.blocks_this() && link.other.category != Some(StatusCategory::Done))
    }
}

/// A ticket's place among other tickets, as its last sync saw them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relations {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<RelatedTicket>,
    /// Its sub-tasks
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<RelatedTicket>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<TicketLink>,
}

impl Relations {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.parent.is_none() && self.children.is_empty() && self.links.is_empty()
    }
}

/// Another ticket, which need not be assigned to the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelatedTicket {
    pub key: TicketKey,
    /// Empty when Jira left it out
    pub summary: String,
    /// Status name as Jira shows it; empty when Jira left it out
    pub status: String,
    /// `None` when Jira left the category out or sent one tocca does not know
    pub category: Option<StatusCategory>,
    pub url: String,
}

/// A Jira issue link between a ticket and `other`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketLink {
    /// Jira's id for the link, which removing it needs
    pub id: String,
    pub kind: LinkType,
    pub direction: LinkDirection,
    pub other: RelatedTicket,
}

impl TicketLink {
    /// How the ticket relates to `other`, in Jira's wording, such as
    /// `is blocked by`.
    #[must_use]
    pub fn label(&self) -> &str {
        let wording = match self.direction {
            LinkDirection::Inward => &self.kind.inward,
            LinkDirection::Outward => &self.kind.outward,
        };
        if wording.trim().is_empty() {
            &self.kind.name
        } else {
            wording
        }
    }

    /// Whether `other` blocks the ticket: the inward side of a blocking link.
    #[must_use]
    pub fn blocks_this(&self) -> bool {
        self.direction == LinkDirection::Inward && self.kind.is_blocking()
    }
}

/// A kind of issue link, with its wording for each side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkType {
    /// Such as `Blocks`
    pub name: String,
    /// How the inward side reads, such as `is blocked by`
    pub inward: String,
    /// How the outward side reads, such as `blocks`
    pub outward: String,
}

impl LinkType {
    /// Whether this is Jira's blocking link type. Its name is `Blocks` on a
    /// standard site; a renamed one is still recognized by its inward wording.
    #[must_use]
    pub fn is_blocking(&self) -> bool {
        self.name.eq_ignore_ascii_case("blocks")
            || self
                .inward
                .as_bytes()
                .windows(10)
                .any(|window| window.eq_ignore_ascii_case(b"blocked by"))
    }
}

/// Which side of a link a ticket is on. On the inward side the ticket reads
/// as the link type's `inward` wording toward the other ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkDirection {
    Inward,
    Outward,
}

/// A relation the user adds from a ticket to another one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NewRelation {
    /// An issue link of the type named `link_type`, with the ticket on the
    /// `direction` side: on the inward side of `Blocks`, the other ticket
    /// blocks it.
    Link {
        link_type: String,
        direction: LinkDirection,
    },
    /// The other ticket becomes the ticket's parent.
    ChildOf,
    /// The ticket becomes the other ticket's parent.
    ParentOf,
}

/// A ticket's description and latest comments, in Slack mrkdwn so the thread
/// panel shows them like messages.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discussion {
    /// Empty when the ticket has none
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// The latest comments, oldest first
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<Message>,
    /// Older comments left out of `comments`
    #[serde(default, skip_serializing_if = "is_zero")]
    pub earlier: usize,
    /// The ticket's files that the description and comments show, which
    /// their text refers to as `<attachment:ID|name>`
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
}

impl Discussion {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.description.is_empty()
            && self.comments.is_empty()
            && self.earlier == 0
            && self.attachments.is_empty()
    }
}

/// A file attached to a Jira ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// Jira's attachment id, a decimal number
    pub id: String,
    pub filename: String,
    /// The media type Jira detected, such as `image/png`
    pub mime_type: String,
    /// Size in bytes
    pub size: u64,
    /// Where a browser signed in to Jira opens the file
    pub url: String,
}

impl Attachment {
    /// Largest image shown in place; a bigger one is listed like a file.
    pub const INLINE_LIMIT: u64 = 10 * 1024 * 1024;

    /// Image types the webview shows. Others, such as TIFF or PSD, are
    /// listed like any file.
    const INLINE_TYPES: [&str; 6] = [
        "image/png",
        "image/jpeg",
        "image/gif",
        "image/webp",
        "image/bmp",
        "image/svg+xml",
    ];

    /// Whether the panel shows the file as an image in place
    #[must_use]
    pub fn shows_inline(&self) -> bool {
        self.size <= Self::INLINE_LIMIT && Self::INLINE_TYPES.contains(&self.mime_type.as_str())
    }

    /// The size for people, such as `163 KB`
    #[must_use]
    pub fn size_label(&self) -> String {
        const KB: u64 = 1024;
        const MB: u64 = KB * KB;
        match self.size {
            bytes if bytes < KB => format!("{bytes} B"),
            bytes if bytes < MB => format!("{} KB", bytes.div_ceil(KB)),
            bytes => {
                let tenths = bytes.saturating_mul(10).div_ceil(MB);
                format!("{}.{} MB", tenths / 10, tenths % 10)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    fn attachment(mime_type: &str, size: u64) -> Attachment {
        Attachment {
            id: "10001".to_owned(),
            filename: "file".to_owned(),
            mime_type: mime_type.to_owned(),
            size,
            url: String::new(),
        }
    }

    #[rstest]
    #[case::bytes(512, "512 B")]
    #[case::kilobytes_round_up(166_533, "163 KB")]
    #[case::megabytes_to_a_tenth(1_572_864, "1.5 MB")]
    fn attachment_sizes_read_for_people(#[case] size: u64, #[case] expected: &str) {
        assert_eq!(attachment("text/plain", size).size_label(), expected);
    }

    #[rstest]
    #[case::png("image/png", 166_533, true)]
    #[case::too_large("image/png", Attachment::INLINE_LIMIT + 1, false)]
    #[case::image_the_webview_cannot_show("image/tiff", 1024, false)]
    fn only_shown_image_types_within_the_limit_show_in_place(
        #[case] mime_type: &str,
        #[case] size: u64,
        #[case] expected: bool,
    ) {
        assert_eq!(attachment(mime_type, size).shows_inline(), expected);
    }

    fn link(
        name: &str,
        inward: &str,
        direction: LinkDirection,
        category: Option<StatusCategory>,
    ) -> TicketLink {
        TicketLink {
            id: "20001".to_owned(),
            kind: LinkType {
                name: name.to_owned(),
                inward: inward.to_owned(),
                outward: "blocks".to_owned(),
            },
            direction,
            other: RelatedTicket {
                key: TicketKey::parse("OPS-7").unwrap(),
                summary: String::new(),
                status: String::new(),
                category,
                url: "https://example.test/browse/OPS-7".to_owned(),
            },
        }
    }

    #[rstest]
    #[case::open_blocker(
        "Blocks",
        "is blocked by",
        LinkDirection::Inward,
        Some(StatusCategory::InProgress),
        true
    )]
    #[case::done_blocker(
        "Blocks",
        "is blocked by",
        LinkDirection::Inward,
        Some(StatusCategory::Done),
        false
    )]
    #[case::unknown_status("Blocks", "is blocked by", LinkDirection::Inward, None, true)]
    #[case::renamed_type(
        "Hindernis",
        "is blocked by",
        LinkDirection::Inward,
        Some(StatusCategory::ToDo),
        true
    )]
    #[case::blocks_another(
        "Blocks",
        "is blocked by",
        LinkDirection::Outward,
        Some(StatusCategory::ToDo),
        false
    )]
    #[case::other_type(
        "Relates",
        "relates to",
        LinkDirection::Inward,
        Some(StatusCategory::ToDo),
        false
    )]
    fn only_open_tickets_blocking_this_one_are_unresolved_blockers(
        #[case] name: &str,
        #[case] inward: &str,
        #[case] direction: LinkDirection,
        #[case] category: Option<StatusCategory>,
        #[case] blocked: bool,
    ) {
        let ticket = Ticket {
            key: TicketKey::parse("DEMO-42").unwrap(),
            summary: "Export invoices".to_owned(),
            status: "In Progress".to_owned(),
            category: StatusCategory::InProgress,
            url: "https://example.test/browse/DEMO-42".to_owned(),
            updated_at: "2026-12-01T12:00:00Z".parse().unwrap(),
            discussion: Discussion::default(),
            relations: Relations {
                links: vec![link(name, inward, direction, category)],
                ..Relations::default()
            },
            not_mine: false,
            unavailable: None,
        };
        assert_eq!(ticket.unresolved_blockers().count() == 1, blocked);
    }

    #[test]
    fn tickets_cached_before_relations_load_without_them() {
        let cached = r#"{
            "key": "DEMO-42",
            "summary": "Export invoices",
            "status": "In Progress",
            "category": "InProgress",
            "url": "https://example.test/browse/DEMO-42",
            "updated_at": "2026-12-01T12:00:00Z",
            "discussion": { "description": "", "comments": [], "earlier": 0 }
        }"#;
        let ticket: Ticket = serde_json::from_str(cached).unwrap();
        assert_eq!(ticket.relations, Relations::default());
    }
}
