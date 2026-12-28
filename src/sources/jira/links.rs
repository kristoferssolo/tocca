//! Linking issues and setting an issue's parent.
//!
//! `POST /rest/api/3/issueLink` answers 201 without a body, so the new
//! link's id comes from the next search. It answers 404 alike for a missing
//! issue, a missing link type, disabled linking, and a missing *Link issues*
//! permission, so [`JiraClient::link`](super::JiraClient::link) checks the
//! link type against `GET /rest/api/3/issueLinkType` first.

use crate::{
    domain::{LinkType, TicketKey},
    sources::jira::{JiraError, JiraErrorBody, search::IssueLinkType},
};
use reqwest::StatusCode;
use serde::Deserialize;

pub const LINK_PATH: &str = "/rest/api/3/issueLink";
pub const LINK_TYPES_PATH: &str = "/rest/api/3/issueLinkType";

pub fn issue_path(key: &TicketKey) -> String {
    format!("/rest/api/3/issue/{key}")
}

/// Response of `GET /rest/api/3/issueLinkType`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueLinkTypes {
    #[serde(default)]
    issue_link_types: Vec<IssueLinkType>,
}

impl From<IssueLinkTypes> for Vec<LinkType> {
    fn from(listed: IssueLinkTypes) -> Self {
        listed
            .issue_link_types
            .into_iter()
            .map(LinkType::from)
            .collect()
    }
}

/// The type in `types` named `name`, ignoring case.
///
/// # Errors
///
/// [`JiraError::UnknownLinkType`] with the names the site has.
pub fn find_type<'a>(types: &'a [LinkType], name: &str) -> Result<&'a LinkType, JiraError> {
    types
        .iter()
        .find(|kind| kind.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| JiraError::UnknownLinkType {
            requested: name.to_owned(),
            available: types.iter().map(|kind| kind.name.clone()).collect(),
        })
}

/// Names a 413, which Jira sends when an issue already has as many links as
/// the site allows.
pub fn link_error(error: JiraError) -> JiraError {
    match error {
        JiraError::Status {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            body,
        } => JiraError::TooManyLinks(body),
        other => other,
    }
}

/// Names Jira refusing the parent: a 400 that blames the parent field, such
/// as for an issue type the hierarchy does not allow under it, or a 422.
pub fn parent_error(error: JiraError, key: &TicketKey, parent: &TicketKey) -> JiraError {
    let rejected = |body: JiraErrorBody| JiraError::ParentRejected {
        key: key.clone(),
        parent: parent.clone(),
        body,
    };
    match error {
        JiraError::Status {
            status: StatusCode::BAD_REQUEST,
            body,
        } if body.errors.keys().any(|field| field.starts_with("parent")) => rejected(body),
        JiraError::Status {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            body,
        } => rejected(body),
        other => other,
    }
}
