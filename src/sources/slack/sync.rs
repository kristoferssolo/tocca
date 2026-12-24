use crate::{
    domain::Context,
    sources::slack::{SlackClient, SlackError, review::ReviewPost},
    store::Source,
    sync::{
        ContextSource, PullRequestRef, ReviewSharer, SharePullRequest, SourceError, SourceFetch,
    },
};
use std::borrow::Cow;

/// Adapts a Slack workspace and its review channel to the sync service.
#[derive(Debug)]
pub struct SlackSource {
    client: SlackClient,
    review_channel_id: String,
}

impl SlackSource {
    /// Use `client` to read Slack threads and share pull requests in `review_channel_id`.
    #[must_use]
    pub fn new(client: SlackClient, review_channel_id: impl Into<String>) -> Self {
        Self {
            client,
            review_channel_id: review_channel_id.into(),
        }
    }
}

impl ContextSource for SlackSource {
    fn source(&self) -> Source {
        Source::Slack
    }

    async fn fetch(&self) -> Result<SourceFetch, SourceError> {
        let (threads, shared) = self
            .client
            .threads_and_shared_pull_requests(&self.review_channel_id)
            .await?;
        let contexts = threads.into_iter().map(Context::Slack).collect();
        let shared_prs = shared
            .iter()
            .map(|pr| PullRequestRef::new(&pr.repo, pr.number))
            .collect();
        Ok(SourceFetch::with_shared_prs(contexts, shared_prs))
    }
}

impl ReviewSharer for SlackSource {
    async fn share_for_review(&self, prs: &[SharePullRequest]) -> Result<(), SourceError> {
        let labels = prs
            .iter()
            .map(|pr| {
                let SharePullRequest {
                    repo,
                    number,
                    title,
                    url,
                } = pr;
                let title = title
                    .as_deref()
                    .map_or_else(|| Cow::Owned(format!("{repo}#{number}")), Cow::Borrowed);
                let url = url.as_deref().map_or_else(
                    || Cow::Owned(format!("https://github.com/{repo}/pull/{number}")),
                    Cow::Borrowed,
                );
                (title, url)
            })
            .collect::<Vec<_>>();
        let posts = prs
            .iter()
            .zip(&labels)
            .map(|(pr, (title, url))| ReviewPost {
                repo: &pr.repo,
                number: pr.number,
                title,
                url,
            })
            .collect::<Vec<_>>();
        self.client
            .share_since(&self.review_channel_id, &posts, self.client.oldest())
            .await?;
        Ok(())
    }
}

impl From<SlackError> for SourceError {
    fn from(error: SlackError) -> Self {
        let retry_after = match &error {
            SlackError::RateLimited { retry_after, .. } => *retry_after,
            _ => None,
        };
        let kind = error.failure_kind();
        Self::from_error_with_retry_after(error, retry_after).with_kind(kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{ChannelKind, ThreadId, ThreadState},
        sources::slack::tests::{ME, client, fixture_json, ok_json, server},
        store::Store,
        sync::SyncServiceBuilder,
    };
    use claims::{assert_err, assert_ok, assert_some, assert_some_eq};
    use jiff::Timestamp;
    use rstest::rstest;
    use serde_json::json;
    use std::{assert_matches, error::Error as _, slice, time::Duration};
    use wiremock::{
        Mock, MockBuilder, MockServer, ResponseTemplate,
        matchers::{body_json, header, method, path, query_param, query_param_is_missing},
    };

    const REVIEW: &str = "C0REVIEW";

    fn review_history() -> MockBuilder {
        Mock::given(method("GET"))
            .and(path("/api/conversations.history"))
            .and(query_param("channel", REVIEW))
    }

    async fn mount_review_posts(server: &MockServer) {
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
    async fn refresh_round_trips_a_dm_and_records_review_posts(#[future(awt)] server: MockServer) {
        Mock::given(path("/api/users.conversations"))
            .respond_with(ok_json(&json!({
                "ok": true, "channels": [{ "id": "D0ADA", "is_im": true, "user": "U0ADA" }]
            })))
            .expect(1)
            .mount(&server)
            .await;
        let mut history = fixture_json("history_dm.json");
        history["messages"][0]["text"] = json!("Do you have a minute, <@U0LIN|old-handle>?");
        Mock::given(path("/api/conversations.history"))
            .and(query_param("channel", "D0ADA"))
            .respond_with(ok_json(&history))
            .expect(1)
            .mount(&server)
            .await;
        for (id, info) in [
            ("U0ADA", fixture_json("users_info.json")),
            ("U0LIN", json!({ "ok": true, "user": { "name": "lin" } })),
            (ME, json!({ "ok": true, "user": { "name": "sam" } })),
        ] {
            Mock::given(path("/api/users.info"))
                .and(query_param("user", id))
                .respond_with(ok_json(&info))
                .expect(1)
                .mount(&server)
                .await;
        }
        for ts in ["1796985000.000900", "1796988600.000800"] {
            Mock::given(path("/api/chat.getPermalink"))
                .and(query_param("channel", "D0ADA"))
                .and(query_param("message_ts", ts))
                .respond_with(ok_json(&json!({
                    "ok": true,
                    "permalink": format!(
                        "https://northwind.slack.com/archives/D0ADA/p{}",
                        ts.replace('.', "")
                    ),
                })))
                .expect(1)
                .mount(&server)
                .await;
        }
        mount_review_posts(&server).await;

        let now: Timestamp = assert_ok!("2026-12-11T14:00:00Z".parse());
        let store = assert_ok!(Store::connect("sqlite::memory:").await);
        let service = assert_ok!(
            SyncServiceBuilder::new(store.clone())
                .with_clock(move || now)
                .with_slack_action_source(SlackSource::new(client(&server), REVIEW))
                .build()
                .await
        );
        let report = assert_ok!(service.refresh_source(Source::Slack).await);
        let id = ThreadId::for_slack_thread("D0ADA", "1796988600.000800");
        let ids = report
            .snapshot
            .threads
            .iter()
            .map(|thread| thread.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, [id.as_str(), "slack:D0ADA/1796985000.000900"]);
        let thread = assert_some!(report.snapshot.threads.first());
        let [context] = thread.contexts.as_slice() else {
            panic!("expected one DM context");
        };
        let Context::Slack(dm) = &context.context else {
            panic!("expected Slack context");
        };
        assert_eq!(dm.kind, ChannelKind::DirectMessage);
        let texts = dm
            .messages
            .iter()
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(texts, ["Do you have a minute, @lin?"]);

        let shared = assert_ok!(store.load_shared_prs().await);
        assert_eq!(shared.len(), 3);
        for (repo, number) in [
            ("northwind/billing-api", 365),
            ("northwind/web", 88),
            ("northwind/web", 91),
        ] {
            assert_some_eq!(shared.get(&(repo.to_owned(), number)), &now);
        }

        let until = assert_ok!("2026-12-12T14:00:00Z".parse());
        let snoozed = assert_ok!(service.snooze(&id, until).await);
        let reloaded = assert_ok!(
            SyncServiceBuilder::new(store)
                .with_clock(move || now)
                .build()
                .await
        );
        let snapshot = reloaded.snapshot();
        let thread = assert_some!(snapshot.threads.iter().find(|thread| thread.id == id));
        assert_eq!(thread.state, ThreadState::Snoozed { until });
        assert_eq!(snapshot.threads, snoozed.threads);
    }

    #[rstest]
    #[tokio::test]
    async fn an_excluded_review_channel_still_records_review_posts(
        #[future(awt)] server: MockServer,
    ) {
        Mock::given(path("/api/users.conversations"))
            .respond_with(ok_json(&json!({ "ok": true, "channels": [
                { "id": "C0FUN", "name": "fun" },
                { "id": REVIEW, "name": "code-reviews" },
            ] })))
            .mount(&server)
            .await;
        Mock::given(path("/api/conversations.history"))
            .and(query_param("channel", "C0FUN"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let mut posts = fixture_json("history_review_page_1.json");
        posts["messages"][0]["user"] = json!(ME);
        posts["response_metadata"] = json!(null);
        review_history()
            .respond_with(ok_json(&posts))
            .expect(1)
            .mount(&server)
            .await;
        let client = client(&server).excluding(vec!["fun".to_owned(), REVIEW.to_owned()]);

        let fetch = assert_ok!(ContextSource::fetch(&SlackSource::new(client, REVIEW)).await);

        assert_eq!(fetch.contexts, []);
        assert_eq!(fetch.shared_prs.len(), 3);
    }

    #[rstest]
    #[case::cached(
        Some("DEMO-60: Map pre-offer status"),
        Some("https://github.com/northwind/billing-api/pull/400/files"),
        "<https://github.com/northwind/billing-api/pull/400/files|DEMO-60: Map pre-offer status>"
    )]
    #[case::fallback(
        None,
        None,
        "<https://github.com/northwind/billing-api/pull/400|northwind/billing-api#400>"
    )]
    #[tokio::test]
    async fn review_sharer_posts_the_linked_title(
        #[future(awt)] server: MockServer,
        #[case] title: Option<&str>,
        #[case] url: Option<&str>,
        #[case] text: &str,
    ) {
        mount_review_posts(&server).await;
        Mock::given(method("POST"))
            .and(path("/api/chat.postMessage"))
            .and(header("authorization", "Bearer xoxp-test-token"))
            .and(body_json(json!({
                "channel": REVIEW, "text": text, "unfurl_links": false, "unfurl_media": false
            })))
            .respond_with(ok_json(&fixture_json("post_message.json")))
            .expect(1)
            .mount(&server)
            .await;
        let source = SlackSource::new(client(&server), REVIEW);
        let pr = SharePullRequest {
            repo: "northwind/billing-api".to_owned(),
            number: 400,
            title: title.map(str::to_owned),
            url: url.map(str::to_owned),
        };
        assert_ok!(ReviewSharer::share_for_review(&source, slice::from_ref(&pr)).await);
    }

    #[rstest]
    #[tokio::test]
    async fn review_sharer_reports_already_shared_without_posting(
        #[future(awt)] server: MockServer,
    ) {
        mount_review_posts(&server).await;
        Mock::given(method("POST"))
            .and(path("/api/chat.postMessage"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let source = SlackSource::new(client(&server), REVIEW);
        let pr = SharePullRequest {
            repo: "Northwind/Billing-API".to_owned(),
            number: 365,
            title: None,
            url: None,
        };
        let error =
            assert_err!(ReviewSharer::share_for_review(&source, slice::from_ref(&pr)).await);
        assert_matches!(
            error.source().and_then(|source| source.downcast_ref::<SlackError>()),
            Some(SlackError::AlreadyShared { repo, number: 365, .. }) if repo == "Northwind/Billing-API"
        );
    }

    #[rstest]
    #[tokio::test]
    async fn context_source_keeps_slacks_rate_limit_hint(#[future(awt)] server: MockServer) {
        Mock::given(path("/api/users.conversations"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "60"))
            .expect(1)
            .mount(&server)
            .await;
        let source = SlackSource::new(client(&server), REVIEW);
        let error = assert_err!(ContextSource::fetch(&source).await);
        assert_some_eq!(error.retry_after(), Duration::from_secs(60));
        assert_matches!(
            error
                .source()
                .and_then(|source| source.downcast_ref::<SlackError>()),
            Some(SlackError::RateLimited {
                method: "users.conversations",
                ..
            })
        );
    }
}
