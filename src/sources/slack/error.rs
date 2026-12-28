use crate::failure::FailureKind;
use jiff::Timestamp;
use reqwest::StatusCode;
use serde::{Deserialize, de::DeserializeOwned};
use std::time::Duration;
use thiserror::Error;

/// Everything that can go wrong while reading Slack or posting to it.
///
/// Slack reports most failures with HTTP 200 and `{"ok": false, "error":
/// "<code>"}`; the variants that carry a `method` name the Web API method
/// that failed, such as `conversations.history`.
#[derive(Debug, Error)]
pub enum SlackError {
    /// The request did not complete: no connection, a TLS failure, or a
    /// timeout.
    #[error("could not reach Slack")]
    Http(#[from] reqwest::Error),
    /// `invalid_auth`, `not_authed`, `token_revoked`, `token_expired`, or
    /// `account_inactive`: the token is wrong, revoked, or its user is gone.
    #[error("Slack rejected the token on {method}: {code}")]
    InvalidAuth { method: &'static str, code: String },
    /// `missing_scope`: the token lacks a scope. `needed` names it and
    /// `provided` lists the token's scopes, when Slack says.
    #[error(
        "{method} needs the {} scope, which the token lacks",
        needed.as_deref().unwrap_or("unnamed")
    )]
    MissingScope {
        method: &'static str,
        needed: Option<String>,
        provided: Option<String>,
    },
    /// `not_in_channel`: the user must join the channel first, such as before
    /// posting to the review channel.
    #[error("{method} failed because the user is not in the channel")]
    NotInChannel { method: &'static str },
    /// HTTP 429. `retry_after` is how long Slack asked to wait, when it said.
    /// The client already waited and retried short waits before returning
    /// this.
    #[error("Slack is rate limiting {method}")]
    RateLimited {
        method: &'static str,
        retry_after: Option<Duration>,
    },
    /// Any other `ok: false` response, such as `channel_not_found`.
    #[error("{method} failed: {code}")]
    Api { method: &'static str, code: String },
    /// An unsuccessful HTTP status other than 429, such as a 503 during an
    /// outage.
    #[error("Slack answered {status} to {method}")]
    Status {
        method: &'static str,
        status: StatusCode,
    },
    /// A response whose body does not have the documented shape.
    #[error("Slack sent a response to {method} that does not have the expected shape")]
    Decode {
        method: &'static str,
        #[source]
        source: serde_json::Error,
    },
    /// A page whose next page is itself, which would never end
    #[error("Slack returned the same page of {method} twice")]
    RepeatedPage { method: &'static str },
    /// A message `ts` that is not `<seconds>.<microseconds>`.
    #[error("Slack sent the message timestamp {0:?}, which tocca cannot read")]
    InvalidTimestamp(String),
    /// The pull request is already in the review channel, posted at
    /// `shared_at`, so nothing was posted.
    #[error("{repo}#{number} was already shared for review at {shared_at}")]
    AlreadyShared {
        repo: String,
        number: u64,
        shared_at: Timestamp,
    },
}

impl SlackError {
    /// What kind of failure this is, for logs that must not carry its text
    #[must_use]
    pub fn failure_kind(&self) -> FailureKind {
        match self {
            Self::Http(error) => FailureKind::of_request(error),
            Self::InvalidAuth { .. } => FailureKind::Auth,
            Self::MissingScope { .. } | Self::NotInChannel { .. } => FailureKind::Forbidden,
            Self::RateLimited { .. } => FailureKind::RateLimited,
            Self::Api { .. } | Self::AlreadyShared { .. } => FailureKind::Rejected,
            Self::Status { status, .. } => FailureKind::Status(status.as_u16()),
            Self::Decode { .. } | Self::RepeatedPage { .. } | Self::InvalidTimestamp(_) => {
                FailureKind::UnexpectedResponse
            }
        }
    }
}

/// The fields every Web API response has, whatever the method.
#[derive(Debug, Deserialize)]
struct Envelope {
    ok: bool,
    error: Option<String>,
    needed: Option<String>,
    provided: Option<String>,
}

/// A Slack Web API payload that includes the top-level `ok` flag so successful
/// responses can be decoded in a single JSON pass.
pub(super) trait SlackPayload: DeserializeOwned {
    fn is_ok(&self) -> bool;
}

#[cfg(test)]
impl SlackPayload for serde_json::Value {
    fn is_ok(&self) -> bool {
        self.get("ok").and_then(Self::as_bool).unwrap_or(false)
    }
}

/// Decodes the body of an HTTP 200 response from `method`, turning
/// `ok: false` into the matching error.
pub(super) fn decode<T: SlackPayload>(method: &'static str, body: &[u8]) -> Result<T, SlackError> {
    match serde_json::from_slice::<T>(body) {
        Ok(payload) if payload.is_ok() => Ok(payload),
        Ok(_) => {
            let envelope: Envelope = serde_json::from_slice(body)
                .map_err(|source| SlackError::Decode { method, source })?;
            Err(from_envelope(method, envelope))
        }
        Err(source) => {
            if let Ok(envelope) = serde_json::from_slice::<Envelope>(body)
                && !envelope.ok
            {
                return Err(from_envelope(method, envelope));
            }
            Err(SlackError::Decode { method, source })
        }
    }
}

fn from_envelope(method: &'static str, envelope: Envelope) -> SlackError {
    let code = envelope.error.unwrap_or_else(|| "unknown_error".to_owned());
    match code.as_str() {
        "invalid_auth" | "not_authed" | "token_revoked" | "token_expired" | "account_inactive" => {
            SlackError::InvalidAuth { method, code }
        }
        "missing_scope" => SlackError::MissingScope {
            method,
            needed: envelope.needed,
            provided: envelope.provided,
        },
        "not_in_channel" => SlackError::NotInChannel { method },
        _ => SlackError::Api { method, code },
    }
}

/// Turns an unsuccessful HTTP status into an error. `retry_after` is the raw
/// `Retry-After` header, which Slack sends as a number of seconds.
pub fn from_status(
    method: &'static str,
    status: StatusCode,
    retry_after: Option<&str>,
) -> SlackError {
    if status == StatusCode::TOO_MANY_REQUESTS {
        let retry_after = retry_after
            .and_then(|value| value.trim().parse().ok())
            .map(Duration::from_secs);
        return SlackError::RateLimited {
            method,
            retry_after,
        };
    }
    SlackError::Status { method, status }
}

/// Reads a Slack message `ts`, such as `1796983200.000100`: seconds since the
/// epoch, a dot, and six digits of microseconds that make it unique within a
/// channel.
pub fn timestamp(ts: &str) -> Result<Timestamp, SlackError> {
    let invalid = || SlackError::InvalidTimestamp(ts.to_owned());
    let (seconds, micros) = ts.split_once('.').ok_or_else(invalid)?;
    let all_digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !all_digits(seconds) || micros.len() != 6 || !all_digits(micros) {
        return Err(invalid());
    }
    let seconds: i64 = seconds.parse().map_err(|_| invalid())?;
    let micros: i32 = micros.parse().map_err(|_| invalid())?;
    let nanos = micros.checked_mul(1000).ok_or_else(invalid)?;
    Timestamp::new(seconds, nanos).map_err(|_| invalid())
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_err, assert_ok_eq};
    use rstest::rstest;
    use serde_json::Value;
    use std::assert_matches;

    const MISSING_SCOPE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/slack/error_missing_scope.json"
    ));

    #[test]
    fn missing_scope_names_the_needed_scope() {
        let error = assert_err!(decode::<Value>(
            "chat.postMessage",
            MISSING_SCOPE.as_bytes()
        ));
        assert_eq!(
            error.to_string(),
            "chat.postMessage needs the chat:write scope, which the token lacks"
        );
        assert_matches!(
            error,
            SlackError::MissingScope { needed: Some(needed), provided: Some(provided), .. }
                if needed == "chat:write" && provided.starts_with("channels:history,")
        );
    }

    #[rstest]
    #[case::invalid_auth("invalid_auth")]
    #[case::revoked("token_revoked")]
    #[case::not_authed("not_authed")]
    fn rejected_tokens_are_invalid_auth(#[case] code: &str) {
        let body = format!(r#"{{ "ok": false, "error": "{code}" }}"#);
        assert_matches!(
            decode::<Value>("users.conversations", body.as_bytes()),
            Err(SlackError::InvalidAuth { method: "users.conversations", code: reported })
                if reported == code
        );
    }

    #[rstest]
    #[case::named(
        r#"{ "ok": false, "error": "channel_not_found" }"#,
        "channel_not_found"
    )]
    #[case::unnamed(r#"{ "ok": false }"#, "unknown_error")]
    fn other_codes_are_kept(#[case] body: &str, #[case] expected: &str) {
        assert_matches!(
            decode::<Value>("conversations.history", body.as_bytes()),
            Err(SlackError::Api { code, .. }) if code == expected
        );
    }

    #[rstest]
    #[case::not_json(b"<html>maintenance</html>".as_slice())]
    #[case::missing_ok(br#"{ "channels": [] }"#.as_slice())]
    fn bodies_without_the_envelope_are_decode_errors(#[case] body: &[u8]) {
        assert_matches!(
            decode::<Value>("users.conversations", body),
            Err(SlackError::Decode {
                method: "users.conversations",
                ..
            })
        );
    }

    #[rstest]
    #[case::padded(Some(" 5 "), Some(Duration::from_secs(5)))]
    #[case::unreadable(Some("soon"), None)]
    #[case::absent(None, None)]
    fn rate_limiting_keeps_the_requested_wait(
        #[case] header: Option<&str>,
        #[case] expected: Option<Duration>,
    ) {
        assert_matches!(
            from_status("conversations.history", StatusCode::TOO_MANY_REQUESTS, header),
            SlackError::RateLimited { retry_after, .. } if retry_after == expected
        );
    }

    #[test]
    fn other_statuses_keep_the_status() {
        assert_matches!(
            from_status("users.info", StatusCode::SERVICE_UNAVAILABLE, Some("30")),
            SlackError::Status {
                status: StatusCode::SERVICE_UNAVAILABLE,
                ..
            }
        );
    }

    #[rstest]
    #[case::message("1796983200.000100", "2026-12-11T10:00:00.0001Z")]
    #[case::zero_micros("1796947200.000000", "2026-12-11T00:00:00Z")]
    fn message_timestamps_keep_their_microseconds(#[case] ts: &str, #[case] expected: &str) {
        assert_ok_eq!(timestamp(ts), expected.parse::<Timestamp>().unwrap());
    }

    #[rstest]
    #[case::no_fraction("1796983200")]
    #[case::short_fraction("1796983200.1")]
    #[case::signed("+1796983200.000100")]
    #[case::letters("17969832OO.000100")]
    fn malformed_timestamps_are_rejected(#[case] ts: &str) {
        assert_matches!(timestamp(ts), Err(SlackError::InvalidTimestamp(bad)) if bad == ts);
    }
}
