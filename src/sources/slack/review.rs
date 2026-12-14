//! Tracks which pull requests were posted to the review channel and posts new
//! shares. The normal Slack thread fetch handles inbox contexts, with each
//! top-level channel post belonging to its own Slack thread.

use crate::{
    domain::{PullRequest, pull_request_url},
    sources::slack::{SlackClient, SlackError, error, messages::SlackMessage},
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::{fmt::Write, slice};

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
    pub(super) fn from_messages(messages: &[SlackMessage]) -> Result<Self, SlackError> {
        let mut shared: Vec<SharedPullRequest> = Vec::new();
        for message in messages {
            let mut links = pull_request_links(&message.text).peekable();
            if links.peek().is_none() {
                continue;
            }
            let at = error::timestamp(&message.ts)?;
            for (repo, number) in links {
                match shared.iter_mut().find(|known| known.is(repo, number)) {
                    Some(known) => known.shared_at = known.shared_at.min(at),
                    None => shared.push(SharedPullRequest {
                        repo: repo.to_owned(),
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
fn pull_request_links(text: &str) -> impl Iterator<Item = (&str, u64)> {
    text.split(|c: char| matches!(c, '<' | '>' | '|') || c.is_whitespace())
        .filter_map(pull_request_url)
}

/// The review post: the pull request's title, linked to it. Slack needs `&`,
/// `<`, and `>` escaped in message text, and shows them unescaped.
fn review_text(title: &str, url: &str) -> String {
    let mut out = String::with_capacity(url.len().saturating_add(title.len()).saturating_add(3));
    out.push('<');
    out.push_str(url);
    out.push('|');
    let mut rest = title;
    while let Some(pos) = rest.find(['&', '<', '>']) {
        out.push_str(rest.get(..pos).unwrap_or_default());
        let after = rest.get(pos..).unwrap_or_default();
        if let Some(tail) = after.strip_prefix('&') {
            out.push_str("&amp;");
            rest = tail;
        } else if let Some(tail) = after.strip_prefix('<') {
            out.push_str("&lt;");
            rest = tail;
        } else if let Some(tail) = after.strip_prefix('>') {
            out.push_str("&gt;");
            rest = tail;
        } else {
            break;
        }
    }
    out.push_str(rest);
    out.push('>');
    out
}

/// The text of one review post. A single pull request is its linked title;
/// several are a stack, numbered in the order to review them.
fn post_text(posts: &[ReviewPost<'_>]) -> String {
    if let [post] = posts {
        return review_text(post.title, post.url);
    }
    let mut out = String::from("Stacked, review in order:");
    for (position, post) in (1_u32..).zip(posts) {
        let _ = write!(out, "\n{position}. {}", review_text(post.title, post.url));
    }
    out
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

    /// Posts `pull_requests` to the review channel `channel_id` in one
    /// message, with unfurling off, unless one of them was already posted
    /// there within the lookback window. Several pull requests are posted as a
    /// stack to review in the given order.
    ///
    /// # Errors
    ///
    /// [`SlackError::AlreadyShared`] without posting if a pull request is
    /// already in the channel, [`SlackError::NotInChannel`] if the user has
    /// not joined it, or any other [`SlackError`] from a request.
    pub async fn share_for_review(
        &self,
        channel_id: &str,
        pull_requests: &[PullRequest],
    ) -> Result<Vec<SharedPullRequest>, SlackError> {
        let posts: Vec<ReviewPost<'_>> = pull_requests.iter().map(ReviewPost::from).collect();
        self.share_since(channel_id, &posts, self.oldest()).await
    }

    pub(super) async fn shared_since(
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
        posts: &[ReviewPost<'_>],
        oldest: Timestamp,
    ) -> Result<Vec<SharedPullRequest>, SlackError> {
        if posts.is_empty() {
            return Ok(Vec::new());
        }
        let shared = self.shared_since(channel_id, oldest).await?;
        if let Some((post, known)) = posts
            .iter()
            .find_map(|post| Some((post, shared.get(post.repo, post.number)?)))
        {
            return Err(SlackError::AlreadyShared {
                repo: post.repo.to_owned(),
                number: post.number,
                shared_at: known.shared_at,
            });
        }
        let body = PostMessage {
            channel: channel_id,
            text: post_text(posts),
            unfurl_links: false,
            unfurl_media: false,
        };
        let posted: Posted = self.post(POST_MESSAGE, &body).await?;
        let shared_at = error::timestamp(&posted.ts)?;
        Ok(posts
            .iter()
            .map(|post| SharedPullRequest {
                repo: post.repo.to_owned(),
                number: post.number,
                shared_at,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{Checks, Person, PrRole, PrState, ReviewDecision, Staging},
        sources::slack::{
            Page,
            messages::MessagePage,
            tests::{client, fixture_json, ok_json, server},
        },
    };
    use claims::{assert_none, assert_ok, assert_some, assert_some_eq};
    use rstest::{fixture, rstest};
    use serde_json::json;
    use std::assert_matches;
    use wiremock::{
        Mock, MockBuilder, MockServer, ResponseTemplate,
        matchers::{body_json, header, method, path, query_param, query_param_is_missing},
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
            description: String::new(),
            author: Person {
                id: "sam".to_owned(),
                name: "Sam Rivers".to_owned(),
            },
            role: PrRole::Author,
            state: PrState::Open,
            checks: Checks::Passing,
            review: ReviewDecision::Pending,
            unanswered: Vec::new(),
            reviewed_at: None,
            ticket: None,
            updated_at: at("2026-12-11T12:00:00Z"),
            merged_at: None,
            head_branch: String::new(),
            base_branch: String::new(),
            staging: Staging::Untracked,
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
        assert_eq!(pull_request_links(text).collect::<Vec<_>>(), expected);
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
                .share_since("C0REVIEW", &[(&pull_request).into()], oldest())
                .await
        );

        assert_eq!(
            posted,
            [post_of(
                "northwind/billing-api",
                400,
                "2026-12-11T13:00:00.0001Z"
            )]
        );
    }

    /// The bottom and top of a two-PR stack, the top with a title to escape
    fn stack(bottom: &PullRequest) -> [ReviewPost<'_>; 2] {
        [
            bottom.into(),
            ReviewPost {
                repo: "northwind/billing-api",
                number: 401,
                title: "DEMO-60: Use <T> & | in offers",
                url: "https://github.com/northwind/billing-api/pull/401",
            },
        ]
    }

    const STACK_TEXT: &str = "Stacked, review in order:\n\
        1. <https://github.com/northwind/billing-api/pull/400|DEMO-60: Map pre-offer status>\n\
        2. <https://github.com/northwind/billing-api/pull/401|DEMO-60: Use &lt;T&gt; &amp; | in offers>";

    #[rstest]
    fn post_text_numbers_a_stack_in_review_order(pull_request: PullRequest) {
        assert_eq!(post_text(&stack(&pull_request)), STACK_TEXT);
    }

    #[rstest]
    #[tokio::test]
    async fn sharing_a_stack_posts_one_message_that_reads_back_as_every_member(
        #[future(awt)] server: MockServer,
        pull_request: PullRequest,
    ) {
        mount_review_history(&server).await;
        Mock::given(method("POST"))
            .and(path("/api/chat.postMessage"))
            .and(body_json(json!({
                "channel": "C0REVIEW",
                "text": STACK_TEXT,
                "unfurl_links": false,
                "unfurl_media": false,
            })))
            .respond_with(ok_json(&fixture_json("post_message.json")))
            .expect(1)
            .mount(&server)
            .await;

        let posted = assert_ok!(
            client(&server)
                .share_since("C0REVIEW", &stack(&pull_request), oldest())
                .await
        );

        let expected = [
            post_of("northwind/billing-api", 400, "2026-12-11T13:00:00.0001Z"),
            post_of("northwind/billing-api", 401, "2026-12-11T13:00:00.0001Z"),
        ];
        assert_eq!(posted, expected);
        let message: SlackMessage = assert_ok!(serde_json::from_value(json!({
            "ts": "1796994000.000100",
            "text": STACK_TEXT,
            "user": "U0ME",
        })));
        let read_back = assert_ok!(SharedPullRequests::from_messages(&[message]));
        assert_eq!(read_back.iter().cloned().collect::<Vec<_>>(), expected);
    }

    #[rstest]
    #[tokio::test]
    async fn a_stack_with_a_shared_member_is_refused_without_posting(
        #[future(awt)] server: MockServer,
        pull_request: PullRequest,
    ) {
        mount_review_history(&server).await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let shared = ReviewPost {
            repo: "northwind/billing-api",
            number: 365,
            title: "DEMO-59: Already posted",
            url: "https://github.com/northwind/billing-api/pull/365",
        };

        assert_matches!(
            client(&server)
                .share_since("C0REVIEW", &[(&pull_request).into(), shared], oldest())
                .await,
            Err(SlackError::AlreadyShared { number: 365, .. })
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
            client(&server).share_since("C0REVIEW", &[(&pull_request).into()], oldest()).await,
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
                .share_since("C0REVIEW", &[(&pull_request).into()], oldest())
                .await,
            Err(SlackError::NotInChannel {
                method: "chat.postMessage"
            })
        );
    }
}
