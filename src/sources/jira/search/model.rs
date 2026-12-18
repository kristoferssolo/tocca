use crate::{
    domain::LinkType,
    sources::jira::{adf::needs_media_ids_for_names, search::map::shown},
};
use dioxus::logger::tracing::warn;
use jiff::Timestamp;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, value::RawValue};

#[derive(Debug, Deserialize)]
pub struct Issue {
    pub(super) key: String,
    pub(super) fields: IssueFields,
}

impl Issue {
    /// The attachments whose Media Services ids [`super::ticket`] needs: every
    /// attachment when a file shown in the description or the shown
    /// comments has no name that matches one, otherwise none.
    pub fn attachments_to_identify(&self) -> Vec<String> {
        if self.fields.attachment.is_empty() {
            return Vec::new();
        }
        let filenames = self
            .fields
            .attachment
            .iter()
            .map(|file| file.filename.as_str())
            .collect::<Vec<_>>();
        let comments = self
            .fields
            .comment
            .as_ref()
            .map_or(&[][..], |page| shown(&page.comments));
        let needed = needs_media_ids_for_names(&self.fields.description, &filenames)
            || comments
                .iter()
                .any(|comment| needs_media_ids_for_names(&comment.body, &filenames));
        if needed {
            self.fields
                .attachment
                .iter()
                .map(|file| file.id.clone())
                .collect()
        } else {
            Vec::new()
        }
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct IssueFields {
    pub(super) summary: String,
    pub(super) status: Status,
    pub(super) updated: Timestamp,
    /// An ADF document, or null when the ticket has none
    #[serde(default)]
    pub(super) description: Value,
    #[serde(default)]
    pub(super) comment: Option<CommentPage>,
    pub(super) assignee: Option<User>,
    // Related tickets are decoded one by one, so a malformed one cannot hide
    // the ticket
    #[serde(default)]
    pub(super) parent: Option<Box<RawValue>>,
    #[serde(default)]
    pub(super) subtasks: Option<Vec<Box<RawValue>>>,
    #[serde(default)]
    pub(super) issuelinks: Option<Vec<Box<RawValue>>>,
    #[serde(default, deserialize_with = "deserialize_attachments")]
    pub(super) attachment: Vec<AttachmentEntry>,
}

/// Decodes valid attachment entries once on issue decode, skipping and logging
/// malformed ones. An id must be a decimal number, since it becomes part of a
/// path.
fn deserialize_attachments<'de, D>(deserializer: D) -> Result<Vec<AttachmentEntry>, D::Error>
where
    D: Deserializer<'de>,
{
    let entries = Option::<Vec<Box<RawValue>>>::deserialize(deserializer)?;
    Ok(entries
        .unwrap_or_default()
        .into_iter()
        .filter_map(|raw| {
            let entry = serde_json::from_str::<AttachmentEntry>(raw.get())
                .ok()
                .filter(|entry| {
                    !entry.id.is_empty() && entry.id.bytes().all(|byte| byte.is_ascii_digit())
                });
            if entry.is_none() {
                warn!("Skipping a malformed Jira attachment");
            }
            entry
        })
        .collect())
}

/// One entry of `attachment` (`AttachmentJsonBean`)
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AttachmentEntry {
    pub(super) id: String,
    pub(super) filename: String,
    #[serde(default)]
    pub(super) mime_type: String,
    #[serde(default)]
    pub(super) size: u64,
}

/// Another issue as `parent`, `subtasks`, and `issuelinks` show it
/// (`LinkedIssue`). Jira may leave out any of its fields.
#[derive(Debug, Deserialize)]
pub(super) struct LinkedIssue {
    pub(super) key: String,
    #[serde(default)]
    pub(super) fields: Option<LinkedFields>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LinkedFields {
    #[serde(default)]
    pub(super) summary: Option<String>,
    #[serde(default)]
    pub(super) status: Option<LinkedStatus>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LinkedStatus {
    #[serde(default)]
    pub(super) name: Option<String>,
    #[serde(default)]
    pub(super) status_category: Option<StatusCategoryRef>,
}

/// One entry of `issuelinks` (`IssueLink`). Within an issue, exactly one of
/// `inwardIssue` and `outwardIssue` is set: the other issue, which the
/// issue relates to in the link type's wording for that side.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct IssueLink {
    pub(super) id: String,
    #[serde(rename = "type")]
    pub(super) kind: IssueLinkType,
    pub(super) inward_issue: Option<LinkedIssue>,
    pub(super) outward_issue: Option<LinkedIssue>,
}

/// `IssueLinkType`, also what `GET /rest/api/3/issueLinkType` lists
#[derive(Debug, Deserialize)]
pub struct IssueLinkType {
    #[serde(default)]
    name: String,
    #[serde(default)]
    inward: String,
    #[serde(default)]
    outward: String,
}

impl From<IssueLinkType> for LinkType {
    fn from(kind: IssueLinkType) -> Self {
        Self {
            name: kind.name,
            inward: kind.inward,
            outward: kind.outward,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct CommentPage {
    #[serde(default)]
    pub(super) comments: Vec<Comment>,
    /// Every comment on the ticket, which can be more than `comments` holds
    #[serde(default)]
    pub(super) total: usize,
}

#[derive(Debug, Deserialize)]
pub(super) struct Comment {
    pub(super) id: String,
    /// Absent for some deleted or anonymous accounts
    pub(super) author: Option<User>,
    #[serde(default)]
    pub(super) body: Value,
    pub(super) created: Timestamp,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct User {
    pub(super) account_id: String,
    pub(super) display_name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Status {
    pub(super) name: String,
    pub(super) status_category: StatusCategoryRef,
}

#[derive(Debug, Deserialize)]
pub(super) struct StatusCategoryRef {
    pub(super) key: String,
}

/// The account Jira signed in as (`GET /rest/api/3/myself`)
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Myself {
    pub account_id: String,
    #[serde(default)]
    pub display_name: Option<String>,
}
