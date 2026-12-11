//! The review channel: which pull requests were posted there, and posting
//! one.

use std::slice;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{
    domain::PullRequest,
    sources::slack::{SlackClient, SlackError, error, messages::SlackMessage},
};

const POST_MESSAGE: &str = "chat.postMessage";

/// A pull request posted to the review channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedPullRequest {
    /// `owner/name` as the first post spelled it.
    pub repo: String,
    pub number: u64,
    /// When it was first posted in the lookback window.
    pub shared_at: Timestamp,
}

impl SharedPullRequest {
    /// GitHub ignores case in owner and repository names, so this does too.
    fn is(&self, repo: &str, number: u64) -> bool {
        self.number == number && self.repo.eq_ignore_ascii_case(repo)
    }
}

/// Every pull request posted to the review channel in the lookback window,
/// once each, in the order they were first posted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SharedPullRequests(Vec<SharedPullRequest>);

impl SharedPullRequests {
    /// The post of pull request `number` in `repo`, which is `owner/name` in
    /// any case.
    #[must_use]
    pub fn get(&self, repo: &str, number: u64) -> Option<&SharedPullRequest> {
        self.0.iter().find(|shared| shared.is(repo, number))
    }

    pub fn iter(&self) -> slice::Iter<'_, SharedPullRequest> {
        self.0.iter()
    }

    /// Collects the pull request links in `messages`, keeping each one's
    /// earliest post.
    fn from_messages(messages: &[SlackMessage]) -> Result<Self, SlackError> {
        let mut shared: Vec<SharedPullRequest> = Vec::new();
        for message in messages {
            let links = pull_request_links(&message.text);
            if links.is_empty() {
                continue;
            }
            let at = error::timestamp(&message.ts)?;
            for (repo, number) in links {
                match shared.iter_mut().find(|known| known.is(&repo, number)) {
                    Some(known) => known.shared_at = known.shared_at.min(at),
                    None => shared.push(SharedPullRequest {
                        repo,
                        number,
                        shared_at: at,
                    }),
                }
            }
        }
        shared.sort_by_key(|known| known.shared_at);
        Ok(Self(shared))
    }
}

impl<'a> IntoIterator for &'a SharedPullRequests {
    type Item = &'a SharedPullRequest;
    type IntoIter = slice::Iter<'a, SharedPullRequest>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// The `(owner/name, number)` of every GitHub pull request URL in a
/// message's text. Slack wraps links as `<url>` or `<url|label>`, so `<`,
/// `>`, `|`, and whitespace separate them from the rest.
fn pull_request_links(text: &str) -> Vec<(String, u64)> {
    text.split(|c: char| matches!(c, '<' | '>' | '|') || c.is_whitespace())
        .filter_map(pull_request_url)
        .collect()
}

/// Reads `https://github.com/owner/name/pull/365`, allowing further path
/// segments such as `/files`, a query, or a fragment.
fn pull_request_url(url: &str) -> Option<(String, u64)> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    let path = rest.strip_prefix("github.com/")?;
    let path = path.split(['?', '#']).next()?;
    let mut segments = path.split('/');
    let (owner, name, kind, number) = (
        segments.next()?,
        segments.next()?,
        segments.next()?,
        segments.next()?,
    );
    let is_number = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
    if owner.is_empty() || name.is_empty() || kind != "pull" || !is_number {
        return None;
    }
    Some((format!("{owner}/{name}"), number.parse().ok()?))
}

/// The review post: the pull request's title, linked to it. Slack needs `&`,
/// `<`, and `>` escaped in message text, and shows them unescaped.
fn review_text(title: &str, url: &str) -> String {
    let title = title
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!("<{url}|{title}>")
}

pub(super) struct ReviewPost<'a> {
    pub(super) repo: &'a str,
    pub(super) number: u64,
    pub(super) title: &'a str,
    pub(super) url: &'a str,
}

impl<'a> From<&'a PullRequest> for ReviewPost<'a> {
    fn from(pr: &'a PullRequest) -> Self {
        Self {
            repo: &pr.repo,
            number: pr.number,
            title: &pr.title,
            url: &pr.url,
        }
    }
}

/// Body of `chat.postMessage`.
#[derive(Debug, Serialize)]
struct PostMessage<'a> {
    channel: &'a str,
    text: String,
    unfurl_links: bool,
    unfurl_media: bool,
}

/// Response of `chat.postMessage`, of which only the new message's `ts` is
/// read.
#[derive(Debug, Deserialize)]
struct Posted {
    ts: String,
}

impl SlackClient {
    /// Every GitHub pull request posted to the review channel `channel_id`
    /// within the lookback window. Only top-level messages count, including
    /// replies also sent to the channel.
    ///
    /// # Errors
    ///
    /// Any [`SlackError`] from a request, or
    /// [`SlackError::InvalidTimestamp`] for a post whose `ts` cannot be read.
    pub async fn shared_pull_requests(
        &self,
        channel_id: &str,
    ) -> Result<SharedPullRequests, SlackError> {
        self.shared_since(channel_id, self.oldest()).await
    }

    /// Posts `pull_request` to the review channel `channel_id` as its title
    /// linked to it, with unfurling off, unless it was already posted there
    /// within the lookback window.
    ///
    /// # Errors
    ///
    /// [`SlackError::AlreadyShared`] without posting if the pull request is
    /// already in the channel, [`SlackError::NotInChannel`] if the user has
    /// not joined it, or any other [`SlackError`] from a request.
    pub async fn share_for_review(
        &self,
        channel_id: &str,
        pull_request: &PullRequest,
    ) -> Result<SharedPullRequest, SlackError> {
        self.share_since(channel_id, pull_request.into(), self.oldest())
            .await
    }

    async fn shared_since(
        &self,
        channel_id: &str,
        oldest: Timestamp,
    ) -> Result<SharedPullRequests, SlackError> {
        let messages = self.history(channel_id, oldest).await?;
        SharedPullRequests::from_messages(&messages)
    }

    pub(super) async fn share_since(
        &self,
        channel_id: &str,
        post: ReviewPost<'_>,
        oldest: Timestamp,
    ) -> Result<SharedPullRequest, SlackError> {
        let ReviewPost {
            repo,
            number,
            title,
            url,
        } = post;
        let shared = self.shared_since(channel_id, oldest).await?;
        if let Some(known) = shared.get(repo, number) {
            return Err(SlackError::AlreadyShared {
                repo: repo.to_owned(),
                number,
                shared_at: known.shared_at,
            });
        }
        let body = PostMessage {
            channel: channel_id,
            text: review_text(title, url),
            unfurl_links: false,
            unfurl_media: false,
        };
        let posted: Posted = self.post(POST_MESSAGE, &body).await?;
        Ok(SharedPullRequest {
            repo: repo.to_owned(),
            number,
            shared_at: error::timestamp(&posted.ts)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use claims::{assert_none, assert_ok, assert_some, assert_some_eq};
    use rstest::{fixture, rstest};
    use serde_json::json;
    use wiremock::{
        Mock, MockBuilder, MockServer, ResponseTemplate,
        matchers::{body_json, header, method, path, query_param, query_param_is_missing},
    };

    use super::*;
    use crate::{
        domain::{Checks, Person, PrRole, PrState, ReviewDecision},
        sources::slack::{
            Page,
            messages::MessagePage,
            tests::{client, fixture_json, ok_json, server},
        },
    };

    /// 2026-12-11T00:00:00Z
    const OLDEST: &str = "1796947200";

    fn oldest() -> Timestamp {
        Timestamp::from_second(OLDEST.parse().unwrap()).unwrap()
    }

    fn at(time: &str) -> Timestamp {
        time.parse().unwrap()
    }

    #[fixture]
    fn pull_request() -> PullRequest {
        PullRequest {
            repo: "northwind/billing-api".to_owned(),
            number: 400,
            title: "DEMO-60: Map pre-offer status".to_owned(),
            url: "https://github.com/northwind/billing-api/pull/400".to_owned(),
            author: Person {
                id: "sam".to_owned(),
                name: "Sam Rivers".to_owned(),
            },
            role: PrRole::Author,
            state: PrState::Open,
            checks: Checks::Passing,
            review: ReviewDecision::Pending,
            unanswered: Vec::new(),
            ticket: None,
            updated_at: at("2026-12-11T12:00:00Z"),
        }
    }

    fn post_of(repo: &str, number: u64, shared_at: &str) -> SharedPullRequest {
        SharedPullRequest {
            repo: repo.to_owned(),
            number,
            shared_at: at(shared_at),
        }
    }

    #[rstest]
    #[case::labelled(
        "<https://github.com/northwind/web/pull/365|DEMO-1: Fix it>",
        vec![("northwind/web", 365)]
    )]
    #[case::bare("<https://github.com/northwind/web/pull/88/files>", vec![("northwind/web", 88)])]
    #[case::query_and_fragment(
        "see <https://www.github.com/northwind/web/pull/91?w=1#discussion_r1>",
        vec![("northwind/web", 91)]
    )]
    #[case::several(
        "<https://github.com/a/b/pull/1> and <https://github.com/c/d/pull/2|two>",
        vec![("a/b", 1), ("c/d", 2)]
    )]
    #[case::issue("<https://github.com/northwind/web/issues/12|#12>", Vec::new())]
    #[case::pulls_list("<https://github.com/northwind/web/pulls>", Vec::new())]
    #[case::other_host("<https://gitlab.com/northwind/web/pull/3>", Vec::new())]
    #[case::lookalike_host("<https://notgithub.com/northwind/web/pull/3>", Vec::new())]
    #[case::signed_number("<https://github.com/northwind/web/pull/+3>", Vec::new())]
    fn pull_request_links_are_found_in_message_text(
        #[case] text: &str,
        #[case] expected: Vec<(&str, u64)>,
    ) {
        let links = pull_request_links(text);
        let links: Vec<(&str, u64)> = links
            .iter()
            .map(|(repo, number)| (repo.as_str(), *number))
            .collect();
        assert_eq!(links, expected);
    }

    #[test]
    fn each_pull_request_keeps_its_first_post() {
        let messages: Vec<SlackMessage> =
            ["history_review_page_1.json", "history_review_page_2.json"]
                .into_iter()
                .flat_map(|name| {
                    let page: MessagePage = serde_json::from_value(fixture_json(name)).unwrap();
                    page.into_parts().0
                })
                .collect();
        let shared = assert_ok!(SharedPullRequests::from_messages(&messages));
        assert_eq!(
            shared.iter().cloned().collect::<Vec<_>>(),
            [
                post_of("northwind/billing-api", 365, "2026-12-11T08:00:00.0004Z"),
                post_of("northwind/web", 88, "2026-12-11T11:00:00.0002Z"),
                post_of("northwind/web", 91, "2026-12-11T11:00:00.0002Z"),
            ]
        );
        assert_some!(shared.get("Northwind/Billing-API", 365));
        assert_none!(shared.get("northwind/billing-api", 366));
    }

    #[rstest]
    fn review_text_links_the_unchanged_title(mut pull_request: PullRequest) {
        assert_eq!(
            review_text(&pull_request.title, &pull_request.url),
            "<https://github.com/northwind/billing-api/pull/400|DEMO-60: Map pre-offer status>"
        );
        pull_request.title = "Use <T> & | in titles".to_owned();
        assert_eq!(
            review_text(&pull_request.title, &pull_request.url),
            "<https://github.com/northwind/billing-api/pull/400|Use &lt;T&gt; &amp; | in titles>"
        );
    }

    fn review_history() -> MockBuilder {
        Mock::given(method("GET"))
            .and(path("/api/conversations.history"))
            .and(header("authorization", "Bearer xoxp-test-token"))
            .and(query_param("channel", "C0REVIEW"))
            .and(query_param("oldest", OLDEST))
            .and(query_param("limit", "200"))
    }

    async fn mount_review_history(server: &MockServer) {
        review_history()
            .and(query_param_is_missing("cursor"))
            .respond_with(ok_json(&fixture_json("history_review_page_1.json")))
            .expect(1)
            .mount(server)
            .await;
        review_history()
            .and(query_param("cursor", "bmV4dF90czoxNzk2OTgzMjAw"))
            .respond_with(ok_json(&fixture_json("history_review_page_2.json")))
            .expect(1)
            .mount(server)
            .await;
    }

    #[rstest]
    #[tokio::test]
    async fn shared_pull_requests_read_every_page(#[future(awt)] server: MockServer) {
        mount_review_history(&server).await;

        let shared = assert_ok!(client(&server).shared_since("C0REVIEW", oldest()).await);

        assert_some_eq!(
            shared.get("northwind/billing-api", 365),
            &post_of("northwind/billing-api", 365, "2026-12-11T08:00:00.0004Z")
        );
    }

    #[rstest]
    #[tokio::test]
    async fn sharing_posts_the_linked_title_without_unfurling(
        #[future(awt)] server: MockServer,
        pull_request: PullRequest,
    ) {
        mount_review_history(&server).await;
        Mock::given(method("POST"))
            .and(path("/api/chat.postMessage"))
            .and(header("authorization", "Bearer xoxp-test-token"))
            .and(header("content-type", "application/json; charset=utf-8"))
            .and(body_json(json!({
                "channel": "C0REVIEW",
                "text": "<https://github.com/northwind/billing-api/pull/400|DEMO-60: Map pre-offer status>",
                "unfurl_links": false,
                "unfurl_media": false,
            })))
            .respond_with(ok_json(&fixture_json("post_message.json")))
            .expect(1)
            .mount(&server)
            .await;

        let posted = assert_ok!(
            client(&server)
                .share_since("C0REVIEW", (&pull_request).into(), oldest())
                .await
        );

        assert_eq!(
            posted,
            post_of("northwind/billing-api", 400, "2026-12-11T13:00:00.0001Z")
        );
    }

    #[rstest]
    #[tokio::test]
    async fn sharing_twice_is_refused_without_posting(
        #[future(awt)] server: MockServer,
        mut pull_request: PullRequest,
    ) {
        mount_review_history(&server).await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        pull_request.repo = "Northwind/Billing-API".to_owned();
        pull_request.number = 365;

        assert_matches!(
            client(&server).share_since("C0REVIEW", (&pull_request).into(), oldest()).await,
            Err(SlackError::AlreadyShared { repo, number: 365, shared_at })
                if repo == "Northwind/Billing-API"
                    && shared_at == at("2026-12-11T08:00:00.0004Z")
        );
    }

    #[rstest]
    #[tokio::test]
    async fn sharing_to_a_channel_the_user_left_is_reported(
        #[future(awt)] server: MockServer,
        pull_request: PullRequest,
    ) {
        mount_review_history(&server).await;
        Mock::given(method("POST"))
            .and(path("/api/chat.postMessage"))
            .respond_with(ok_json(&json!({ "ok": false, "error": "not_in_channel" })))
            .mount(&server)
            .await;

        assert_matches!(
            client(&server)
                .share_since("C0REVIEW", (&pull_request).into(), oldest())
                .await,
            Err(SlackError::NotInChannel {
                method: "chat.postMessage"
            })
        );
    }
}
