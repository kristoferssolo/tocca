//! Tracks which pull requests were posted to the review channel and posts new
//! shares. The normal Slack thread fetch handles inbox contexts, with each
//! top-level channel post belonging to its own Slack thread.

use crate::{
    domain::pull_request_url,
    mrkdwn::push_escaped,
    sources::slack::{SlackClient, SlackError, error, messages::SlackMessage},
};
use jiff::Timestamp;
use serde::{Serialize, de::IgnoredAny};
use std::{borrow::Cow, fmt::Write};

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

/// Every pull request linked in the review channel's `messages`, once each
/// with its earliest post, in the order they were first posted
pub(super) fn shared_pull_requests(
    messages: &[SlackMessage],
) -> Result<Vec<SharedPullRequest>, SlackError> {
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
    Ok(shared)
}

/// The `(owner/name, number)` of every GitHub pull request URL in a
/// message's text. Slack wraps links as `<url>` or `<url|label>`, so `<`,
/// `>`, `|`, and whitespace separate them from the rest.
fn pull_request_links(text: &str) -> impl Iterator<Item = (&str, u64)> {
    text.split(|c: char| matches!(c, '<' | '>' | '|') || c.is_whitespace())
        .filter_map(pull_request_url)
}

/// A pull request's linked title. Slack needs `&`, `<`, and `>` escaped in
/// message text, and shows them unescaped.
fn review_text(post: &ReviewPost<'_>) -> String {
    let mut title = String::new();
    push_escaped(&mut title, &post.title);
    format!("<{}|{title}>", post.url)
}

/// The text of one review post. A single pull request is its linked title;
/// several are a stack, numbered in the order to review them.
fn post_text(posts: &[ReviewPost<'_>]) -> String {
    if let [post] = posts {
        return review_text(post);
    }
    let mut out = String::from("Stacked, review in order:");
    for (position, post) in (1_u32..).zip(posts) {
        let _ = write!(out, "\n{position}. {}", review_text(post));
    }
    out
}

pub(super) struct ReviewPost<'a> {
    pub(super) repo: &'a str,
    pub(super) number: u64,
    pub(super) title: Cow<'a, str>,
    pub(super) url: Cow<'a, str>,
}

/// Body of `chat.postMessage`.
#[derive(Debug, Serialize)]
struct PostMessage<'a> {
    channel: &'a str,
    text: String,
    unfurl_links: bool,
    unfurl_media: bool,
}

impl SlackClient {
    pub(super) async fn shared_since(
        &self,
        channel_id: &str,
        oldest: Timestamp,
    ) -> Result<Vec<SharedPullRequest>, SlackError> {
        let messages = self.history(channel_id, oldest).await?;
        shared_pull_requests(&messages)
    }

    pub(super) async fn share_since(
        &self,
        channel_id: &str,
        posts: &[ReviewPost<'_>],
        oldest: Timestamp,
    ) -> Result<(), SlackError> {
        if posts.is_empty() {
            return Ok(());
        }
        let shared = self.shared_since(channel_id, oldest).await?;
        if let Some((post, known)) = posts.iter().find_map(|post| {
            let known = shared
                .iter()
                .find(|known| known.is(post.repo, post.number))?;
            Some((post, known))
        }) {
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
        // Slack posted the message, whatever the rest of its answer holds
        let _: IgnoredAny = self.post(POST_MESSAGE, &body).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::slack::tests::{
        client, fixture_json, mount_review_posts, ok_json, review_history, server,
    };
    use claims::assert_ok;
    use rstest::rstest;
    use serde_json::json;
    use std::assert_matches;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_json, header, method, path, query_param},
    };

    /// 2026-12-11T00:00:00Z
    const OLDEST: &str = "1796947200";

    fn oldest() -> Timestamp {
        Timestamp::from_second(OLDEST.parse().unwrap()).unwrap()
    }

    fn at(time: &str) -> Timestamp {
        time.parse().unwrap()
    }

    const POST: ReviewPost<'static> = ReviewPost {
        repo: "northwind/billing-api",
        number: 400,
        title: Cow::Borrowed("DEMO-60: Map pre-offer status"),
        url: Cow::Borrowed("https://github.com/northwind/billing-api/pull/400"),
    };

    /// The top of a stack on [`POST`], with a title to escape
    const SECOND: ReviewPost<'static> = ReviewPost {
        repo: "northwind/billing-api",
        number: 401,
        title: Cow::Borrowed("DEMO-60: Use <T> & | in offers"),
        url: Cow::Borrowed("https://github.com/northwind/billing-api/pull/401"),
    };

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
    #[case::lookalike_host("<https://notgithub.com/northwind/web/pull/3>", Vec::new())]
    #[case::signed_number("<https://github.com/northwind/web/pull/+3>", Vec::new())]
    fn pull_request_links_are_found_in_message_text(
        #[case] text: &str,
        #[case] expected: Vec<(&str, u64)>,
    ) {
        assert_eq!(pull_request_links(text).collect::<Vec<_>>(), expected);
    }

    async fn mount_history(server: &MockServer) {
        mount_review_posts(server, || {
            review_history().and(query_param("oldest", OLDEST))
        })
        .await;
    }

    #[rstest]
    #[tokio::test]
    async fn shared_pull_requests_read_every_page(#[future(awt)] server: MockServer) {
        mount_history(&server).await;

        let shared = assert_ok!(client(&server).shared_since("C0REVIEW", oldest()).await);

        assert_eq!(
            shared,
            [
                post_of("northwind/billing-api", 365, "2026-12-11T08:00:00.0004Z"),
                post_of("northwind/web", 88, "2026-12-11T11:00:00.0002Z"),
                post_of("northwind/web", 91, "2026-12-11T11:00:00.0002Z"),
            ]
        );
    }

    #[rstest]
    #[tokio::test]
    async fn sharing_posts_the_linked_title_without_unfurling(#[future(awt)] server: MockServer) {
        mount_history(&server).await;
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

        assert_ok!(
            client(&server)
                .share_since("C0REVIEW", &[POST], oldest())
                .await
        );
    }

    const STACK_TEXT: &str = "Stacked, review in order:\n\
        1. <https://github.com/northwind/billing-api/pull/400|DEMO-60: Map pre-offer status>\n\
        2. <https://github.com/northwind/billing-api/pull/401|DEMO-60: Use &lt;T&gt; &amp; | in offers>";

    #[rstest]
    #[tokio::test]
    async fn sharing_a_stack_posts_one_message_that_reads_back_as_every_member(
        #[future(awt)] server: MockServer,
    ) {
        mount_history(&server).await;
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

        assert_ok!(
            client(&server)
                .share_since("C0REVIEW", &[POST, SECOND], oldest())
                .await
        );

        let message: SlackMessage = assert_ok!(serde_json::from_value(json!({
            "ts": "1796994000.000100",
            "text": STACK_TEXT,
            "user": "U0ME",
        })));
        assert_eq!(
            assert_ok!(shared_pull_requests(&[message])),
            [
                post_of("northwind/billing-api", 400, "2026-12-11T13:00:00.0001Z"),
                post_of("northwind/billing-api", 401, "2026-12-11T13:00:00.0001Z"),
            ]
        );
    }

    #[rstest]
    #[case::single_pr(false, "Northwind/Billing-API")]
    #[case::stack_member(true, "northwind/billing-api")]
    #[tokio::test]
    async fn refuses_already_shared_pull_requests_without_posting(
        #[future(awt)] server: MockServer,
        #[case] in_stack: bool,
        #[case] shared_repo: &str,
    ) {
        mount_history(&server).await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let shared = ReviewPost {
            repo: shared_repo,
            number: 365,
            title: "DEMO-59: Already posted".into(),
            url: "https://github.com/northwind/billing-api/pull/365".into(),
        };
        let posts = if in_stack {
            vec![POST, shared]
        } else {
            vec![shared]
        };

        assert_matches!(
            client(&server).share_since("C0REVIEW", &posts, oldest()).await,
            Err(SlackError::AlreadyShared { repo, number: 365, shared_at })
                if repo == shared_repo && shared_at == at("2026-12-11T08:00:00.0004Z")
        );
    }

    #[rstest]
    #[tokio::test]
    async fn sharing_to_a_channel_the_user_left_is_reported(#[future(awt)] server: MockServer) {
        mount_history(&server).await;
        Mock::given(method("POST"))
            .and(path("/api/chat.postMessage"))
            .respond_with(ok_json(&json!({ "ok": false, "error": "not_in_channel" })))
            .mount(&server)
            .await;

        assert_matches!(
            client(&server)
                .share_since("C0REVIEW", &[POST], oldest())
                .await,
            Err(SlackError::NotInChannel {
                method: "chat.postMessage"
            })
        );
    }
}
