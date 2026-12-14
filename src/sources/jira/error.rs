use crate::{domain::TicketKey, failure::FailureKind};
use jiff::{Timestamp, fmt::rfc2822};
use reqwest::StatusCode;
use serde::Deserialize;
use std::{collections::BTreeMap, fmt, time::Duration};
use thiserror::Error;

/// Everything that can go wrong while reading tickets, moving one, or
/// relating two.
#[derive(Debug, Error)]
pub enum JiraError {
    /// The request did not complete: no connection, a TLS failure, or a
    /// timeout.
    #[error("could not reach Jira")]
    Http(#[from] reqwest::Error),
    /// 401: the email or API token is wrong, or the token was revoked.
    #[error("Jira rejected the email or API token: {0}")]
    Unauthorized(JiraErrorBody),
    /// 403: the account is signed in but may not do this.
    #[error("the Jira account is not allowed to do this: {0}")]
    Forbidden(JiraErrorBody),
    /// 404: the issue does not exist, or the account cannot see it. Jira does
    /// not tell the two apart.
    #[error("Jira could not find it: {0}")]
    NotFound(JiraErrorBody),
    /// 429: too many requests. `retry_after` is how long Jira asked to wait,
    /// when it said.
    #[error("Jira is rate limiting requests")]
    RateLimited { retry_after: Option<Duration> },
    /// Any other unsuccessful status, such as 400 for invalid JQL.
    #[error("Jira answered {status}: {body}")]
    Status {
        status: StatusCode,
        body: JiraErrorBody,
    },
    /// A successful response whose body does not have the documented shape.
    #[error("Jira sent a response that does not have the expected shape")]
    Decode(#[source] serde_json::Error),
    /// An issue key that [`TicketKey::parse`] rejects, such as one whose
    /// project prefix contains an underscore.
    #[error("Jira returned the issue key {0:?}, which is not a valid ticket key")]
    InvalidTicketKey(String),
    /// A status category other than `new`, `indeterminate`, or `done`.
    #[error("{key} is in status category {category:?}, which tocca does not know")]
    UnknownStatusCategory { key: TicketKey, category: String },
    /// No available transition leads to the requested status. `available`
    /// lists the target statuses that do, as Jira names them.
    #[error(
        "no transition moves {key} to {requested:?}; it can move to: {}",
        available.join(", ")
    )]
    NoMatchingTransition {
        key: TicketKey,
        requested: String,
        available: Vec<String>,
    },
    /// Stepping through to-do statuses toward `requested` moved the issue to
    /// `reached`, from where no available transition leads on. `available`
    /// lists the target statuses that do.
    #[error(
        "moved {key} to {reached:?} on the way, but no transition moves it on to {requested:?}; it can move to: {}",
        available.join(", ")
    )]
    StuckOnTheWay {
        key: TicketKey,
        requested: String,
        reached: String,
        available: Vec<String>,
    },
    /// The site has no issue link type named `requested`. `available` lists
    /// the ones it has.
    #[error(
        "Jira has no link type {requested:?}; it has: {}",
        available.join(", ")
    )]
    UnknownLinkType {
        requested: String,
        available: Vec<String>,
    },
    /// 413 on linking: an issue already has as many links as the site allows.
    #[error("Jira allows no more links on these tickets: {0}")]
    TooManyLinks(JiraErrorBody),
    /// An attachment's content is larger than the caller accepts.
    #[error("the attachment is larger than {limit} bytes")]
    AttachmentTooLarge { limit: u64 },
    /// An attachment download redirected without a usable `Location`, or
    /// redirected too many times.
    #[error("Jira redirected the attachment download somewhere tocca cannot follow")]
    BadRedirect,
    /// Jira would not make `parent` the parent of `key`, such as when the
    /// issue types do not allow that hierarchy.
    #[error("Jira would not make {parent} the parent of {key}: {body}")]
    ParentRejected {
        key: TicketKey,
        parent: TicketKey,
        body: JiraErrorBody,
    },
}

impl JiraError {
    /// What kind of failure this is, for logs that must not carry its text
    #[must_use]
    pub fn failure_kind(&self) -> FailureKind {
        match self {
            Self::Http(error) => FailureKind::of_request(error),
            Self::Unauthorized(_) => FailureKind::Auth,
            Self::Forbidden(_) => FailureKind::Forbidden,
            Self::NotFound(_) => FailureKind::NotFound,
            Self::RateLimited { .. } => FailureKind::RateLimited,
            Self::Status { status, .. } => FailureKind::Status(status.as_u16()),
            Self::Decode(_)
            | Self::InvalidTicketKey(_)
            | Self::UnknownStatusCategory { .. }
            | Self::BadRedirect => FailureKind::UnexpectedResponse,
            Self::NoMatchingTransition { .. }
            | Self::StuckOnTheWay { .. }
            | Self::UnknownLinkType { .. }
            | Self::TooManyLinks(_)
            | Self::AttachmentTooLarge { .. }
            | Self::ParentRejected { .. } => FailureKind::Rejected,
        }
    }
}

/// Jira's error body (`ErrorCollection`): general messages, and messages per
/// field or parameter.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JiraErrorBody {
    #[serde(default)]
    pub error_messages: Vec<String>,
    #[serde(default)]
    pub errors: BTreeMap<String, String>,
}

impl JiraErrorBody {
    /// Reads an error response body. A body that is not Jira's JSON shape,
    /// such as a proxy's plain-text page, is kept as a single message.
    fn parse(body: &[u8]) -> Self {
        if let Ok(parsed) = serde_json::from_slice(body) {
            return parsed;
        }
        let text = String::from_utf8_lossy(body);
        let text = text.trim();
        if text.is_empty() {
            return Self::default();
        }
        Self {
            error_messages: vec![text.to_owned()],
            errors: BTreeMap::new(),
        }
    }
}

impl fmt::Display for JiraErrorBody {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let field_messages = self
            .errors
            .iter()
            .map(|(field, message)| format!("{field}: {message}"));
        let parts = self
            .error_messages
            .iter()
            .cloned()
            .chain(field_messages)
            .collect::<Vec<_>>();
        if parts.is_empty() {
            return formatter.write_str("no details");
        }
        formatter.write_str(&parts.join("; "))
    }
}

/// Turns an unsuccessful response into an error. `retry_after` is the raw
/// `Retry-After` header and `now` resolves its HTTP-date form.
pub fn from_response(
    status: StatusCode,
    retry_after: Option<&str>,
    body: &[u8],
    now: Timestamp,
) -> JiraError {
    if status == StatusCode::TOO_MANY_REQUESTS {
        return JiraError::RateLimited {
            retry_after: retry_after.and_then(|value| parse_retry_after(value, now)),
        };
    }
    let body = JiraErrorBody::parse(body);
    match status {
        StatusCode::UNAUTHORIZED => JiraError::Unauthorized(body),
        StatusCode::FORBIDDEN => JiraError::Forbidden(body),
        StatusCode::NOT_FOUND => JiraError::NotFound(body),
        _ => JiraError::Status { status, body },
    }
}

/// Reads `Retry-After` as either a number of seconds, which Jira sends, or an
/// HTTP date, which HTTP also allows. A date in the past means no wait.
fn parse_retry_after(value: &str, now: Timestamp) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse() {
        return Some(Duration::from_secs(seconds));
    }
    let at = rfc2822::parse(value).ok()?.timestamp();
    Some(Duration::try_from(now.duration_until(at)).unwrap_or(Duration::ZERO))
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_none, assert_some_eq};
    use rstest::rstest;
    use std::assert_matches;

    const NOT_FOUND_BODY: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/jira/error_not_found.json"
    ));
    const BAD_REQUEST_BODY: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/jira/error_bad_request.json"
    ));

    fn now() -> Timestamp {
        "2026-12-11T10:00:00Z".parse().unwrap()
    }

    #[rstest]
    #[case::unauthorized(StatusCode::UNAUTHORIZED, "Jira rejected the email or API token")]
    #[case::forbidden(StatusCode::FORBIDDEN, "the Jira account is not allowed to do this")]
    #[case::not_found(StatusCode::NOT_FOUND, "Jira could not find it")]
    #[case::other(StatusCode::CONFLICT, "Jira answered 409 Conflict")]
    fn status_selects_the_error_and_keeps_the_messages(
        #[case] status: StatusCode,
        #[case] prefix: &str,
    ) {
        let error = from_response(status, None, NOT_FOUND_BODY.as_bytes(), now());
        assert_eq!(
            error.to_string(),
            format!("{prefix}: Issue does not exist or you do not have permission to see it.")
        );
    }

    #[test]
    fn field_errors_are_shown_with_their_field() {
        let error = from_response(
            StatusCode::BAD_REQUEST,
            None,
            BAD_REQUEST_BODY.as_bytes(),
            now(),
        );
        assert_matches!(
            &error,
            JiraError::Status { status: StatusCode::BAD_REQUEST, body }
                if body.error_messages.is_empty() && body.errors.contains_key("resolution")
        );
        assert_eq!(
            error.to_string(),
            "Jira answered 400 Bad Request: resolution: Field 'resolution' cannot be set. \
             It is not on the appropriate screen, or unknown."
        );
    }

    #[rstest]
    #[case::plain_text(b"Client must be authenticated", "Client must be authenticated")]
    #[case::empty(b"", "no details")]
    fn bodies_without_the_jira_shape_are_still_reported(#[case] body: &[u8], #[case] shown: &str) {
        assert_matches!(
            from_response(StatusCode::UNAUTHORIZED, None, body, now()),
            JiraError::Unauthorized(parsed) if parsed.to_string() == shown
        );
    }

    #[rstest]
    #[case::seconds("30", Duration::from_secs(30))]
    #[case::padded_seconds(" 5 ", Duration::from_secs(5))]
    #[case::http_date("Fri, 11 Dec 2026 10:01:30 GMT", Duration::from_secs(90))]
    #[case::date_in_the_past("Fri, 11 Dec 2026 09:00:00 GMT", Duration::ZERO)]
    fn retry_after_is_read_as_seconds_or_a_date(#[case] header: &str, #[case] wait: Duration) {
        assert_some_eq!(parse_retry_after(header, now()), wait);
    }

    #[test]
    fn unreadable_retry_after_is_dropped() {
        assert_none!(parse_retry_after("soon", now()));
    }

    #[test]
    fn rate_limiting_keeps_the_requested_wait() {
        assert_matches!(
            from_response(StatusCode::TOO_MANY_REQUESTS, Some("12"), b"", now()),
            JiraError::RateLimited { retry_after: Some(wait) } if wait == Duration::from_secs(12)
        );
    }
}
