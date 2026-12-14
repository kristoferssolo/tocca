//! Attachment content (`GET /rest/api/3/attachment/content/{id}`).
//!
//! Jira answers 303 with a `Location` on the Media API, such as
//! `https://api.media.atlassian.com/file/{media id}/binary?token=...`. That
//! URL carries its own short-lived token, so the account's credentials go only
//! to the site. The same redirect tells which Media Services file an
//! attachment is, which is how ADF media nodes refer to it.

use crate::sources::jira::{JiraClient, JiraError, failure, search::Issue};
use dioxus::logger::tracing::warn;
use reqwest::{Response, Url, header::LOCATION};
use std::collections::HashMap;

/// How many redirects an attachment download follows at most
const MAX_REDIRECTS: usize = 3;

/// How many attachments of one issue a sync asks Jira about at most; the
/// rest wait for a later sync.
const MAX_LOOKUPS_PER_ISSUE: usize = 20;

fn content_path(id: &str) -> String {
    format!("/rest/api/3/attachment/content/{id}")
}

impl JiraClient {
    /// The bytes of the attachment `id`, a decimal number, refusing more
    /// than `limit` of them. Follows Jira's redirect to the Media API,
    /// signing only requests to the site.
    ///
    /// # Errors
    ///
    /// [`JiraError::AttachmentTooLarge`] past `limit`,
    /// [`JiraError::BadRedirect`] for a redirect without a usable
    /// `Location` or too many of them, or any [`JiraError`] from a request,
    /// such as [`JiraError::NotFound`] for a deleted attachment.
    pub async fn attachment_content(&self, id: &str, limit: u64) -> Result<Vec<u8>, JiraError> {
        let site = Url::parse(&self.site).map_err(|_| JiraError::BadRedirect)?;
        let mut url = site
            .join(&content_path(id))
            .map_err(|_| JiraError::BadRedirect)?;
        for _ in 0..=MAX_REDIRECTS {
            let mut request = self.http.get(url.clone());
            if url.origin() == site.origin() {
                request = self.sign(request);
            }
            let response = request.send().await?;
            let status = response.status();
            if status.is_redirection() {
                url = location(&url, &response).ok_or(JiraError::BadRedirect)?;
                continue;
            }
            if !status.is_success() {
                return Err(failure(response).await);
            }
            return read_limited(response, limit).await;
        }
        Err(JiraError::BadRedirect)
    }

    /// Attachment id by Media Services file id, for the attachments of
    /// `issue` whose media only that id can match. Remembers each answer, and
    /// stops asking about an issue at the first failure.
    pub(super) async fn media_ids(&self, issue: &Issue) -> HashMap<String, String> {
        let mut found = HashMap::new();
        let mut lookups: usize = 0;
        for id in issue.attachments_to_identify() {
            let known = self
                .media_ids
                .lock()
                .ok()
                .and_then(|known| known.get(&id).cloned());
            let media_id = match known {
                Some(media_id) => media_id,
                None if lookups >= MAX_LOOKUPS_PER_ISSUE => continue,
                None => {
                    lookups = lookups.saturating_add(1);
                    match self.media_id(&id).await {
                        Ok(media_id) => {
                            if let Ok(mut known) = self.media_ids.lock() {
                                known.insert(id.clone(), media_id.clone());
                            }
                            media_id
                        }
                        Err(error) => {
                            warn!(
                                issue_key = issue.key(),
                                attachment_id = id,
                                ?error,
                                "Could not tell which file a Jira attachment is"
                            );
                            // Jira will refuse this one again, but may well
                            // answer for the next; anything else stops here
                            // and waits for a later sync.
                            if !matches!(error, JiraError::NotFound(_) | JiraError::Forbidden(_)) {
                                break;
                            }
                            if let Ok(mut known) = self.media_ids.lock() {
                                known.insert(id.clone(), None);
                            }
                            None
                        }
                    }
                }
            };
            if let Some(media_id) = media_id {
                found.insert(media_id, id);
            }
        }
        found
    }

    /// The Media Services file id of the attachment `id`, read from the
    /// redirect of its content without following it. `None` when Jira sends
    /// the content itself or redirects elsewhere.
    async fn media_id(&self, id: &str) -> Result<Option<String>, JiraError> {
        let url = Url::parse(&self.site)
            .and_then(|site| site.join(&content_path(id)))
            .map_err(|_| JiraError::BadRedirect)?;
        let response = self.sign(self.http.get(url.clone())).send().await?;
        let status = response.status();
        if status.is_redirection() {
            return Ok(location(&url, &response).as_ref().and_then(media_file_id));
        }
        if status.is_success() {
            return Ok(None);
        }
        Err(failure(response).await)
    }
}

/// Where `response` to a request for `url` redirects to
fn location(url: &Url, response: &Response) -> Option<Url> {
    let location = response.headers().get(LOCATION)?.to_str().ok()?;
    url.join(location).ok()
}

/// The `{media id}` of a Media API URL such as `/file/{media id}/binary`
fn media_file_id(url: &Url) -> Option<String> {
    let mut segments = url.path_segments()?;
    segments.find(|segment| *segment == "file")?;
    segments
        .next()
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

async fn read_limited(mut response: Response, limit: u64) -> Result<Vec<u8>, JiraError> {
    let too_large = JiraError::AttachmentTooLarge { limit };
    if response
        .content_length()
        .is_some_and(|length| length > limit)
    {
        return Err(too_large);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        let length = u64::try_from(body.len().saturating_add(chunk.len())).unwrap_or(u64::MAX);
        if length > limit {
            return Err(too_large);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_ok, assert_some_eq};
    use rstest::rstest;
    use std::assert_matches;
    use wiremock::{
        Mock, MockServer, Request, ResponseTemplate,
        matchers::{header, method, path},
    };

    /// `dev@example.com:test-token`, base64-encoded.
    const BASIC_AUTH: &str = "Basic ZGV2QGV4YW1wbGUuY29tOnRlc3QtdG9rZW4=";
    const CONTENT: &str = "/rest/api/3/attachment/content/10001";

    fn client(server: &MockServer) -> JiraClient {
        let site = Url::parse(&server.uri()).unwrap();
        JiraClient::new(&site, "dev@example.com", "test-token").unwrap()
    }

    fn redirect_to(location: &str) -> ResponseTemplate {
        ResponseTemplate::new(303).insert_header("Location", location)
    }

    #[tokio::test]
    async fn downloads_through_the_media_redirect_without_sending_credentials_there() {
        let jira = MockServer::start().await;
        let media = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(CONTENT))
            .and(header("authorization", BASIC_AUTH))
            .respond_with(redirect_to(&format!(
                "{}/file/media-1/binary?token=short-lived",
                media.uri()
            )))
            .expect(1)
            .mount(&jira)
            .await;
        Mock::given(method("GET"))
            .and(path("/file/media-1/binary"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"PNG".as_slice()))
            .expect(1)
            .mount(&media)
            .await;

        let bytes = assert_ok!(client(&jira).attachment_content("10001", 1024).await);

        assert_eq!(bytes, b"PNG");
        let requests = media.received_requests().await.unwrap_or_default();
        assert!(
            requests
                .iter()
                .all(|request: &Request| !request.headers.contains_key("authorization"))
        );
    }

    #[rstest]
    #[case::declared_length(ResponseTemplate::new(200).set_body_bytes(vec![0_u8; 11]))]
    #[case::redirect_loop(redirect_to(CONTENT))]
    #[tokio::test]
    async fn refuses_oversized_content_and_endless_redirects(#[case] response: ResponseTemplate) {
        let jira = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(CONTENT))
            .respond_with(response)
            .mount(&jira)
            .await;

        let error = client(&jira).attachment_content("10001", 10).await;

        assert_matches!(
            error,
            Err(JiraError::AttachmentTooLarge { limit: 10 } | JiraError::BadRedirect)
        );
    }

    #[tokio::test]
    async fn a_deleted_attachment_is_not_found() {
        let jira = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(CONTENT))
            .respond_with(ResponseTemplate::new(404))
            .mount(&jira)
            .await;

        let error = client(&jira).attachment_content("10001", 10).await;

        assert_matches!(error, Err(JiraError::NotFound(_)));
    }

    #[tokio::test]
    async fn reads_the_media_id_from_the_redirect_without_following_it() {
        let jira = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(CONTENT))
            .and(header("authorization", BASIC_AUTH))
            .respond_with(redirect_to(
                "https://api.media.atlassian.com/file/8a356eea-8d70/binary?token=t&dl=true",
            ))
            .expect(1)
            .mount(&jira)
            .await;

        let media_id = assert_ok!(client(&jira).media_id("10001").await);

        assert_some_eq!(media_id, "8a356eea-8d70");
    }

    #[rstest]
    #[case::media_api("https://api.media.atlassian.com/file/abc/binary?token=t", Some("abc"))]
    #[case::elsewhere("https://example.test/download/abc", None)]
    #[case::no_id("https://api.media.atlassian.com/file/", None)]
    fn media_file_ids_come_from_the_file_segment(
        #[case] url: &str,
        #[case] expected: Option<&str>,
    ) {
        let url = Url::parse(url).unwrap();
        assert_eq!(media_file_id(&url).as_deref(), expected);
    }
}
