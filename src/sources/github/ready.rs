//! Marks the user's draft pull requests ready for review

use crate::sources::github::{GitHubClient, GitHubError, model::State};
use serde::{Deserialize, Serialize};

/// Kept apart from the sync queries, so a token that can only read still syncs
const DOCUMENT: &str = include_str!("mark_ready.graphql");

#[derive(Serialize)]
struct FindVariables<'a> {
    owner: &'a str,
    name: &'a str,
    number: u64,
}

#[derive(Serialize)]
struct MarkVariables<'a> {
    id: &'a str,
}

#[derive(Deserialize)]
struct Found {
    repository: Option<FoundRepository>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FoundRepository {
    pull_request: Option<FoundPullRequest>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FoundPullRequest {
    id: String,
    state: State,
    is_draft: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Marked {
    mark_pull_request_ready_for_review: Option<MarkedPayload>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MarkedPayload {
    pull_request: Option<MarkedPullRequest>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MarkedPullRequest {
    is_draft: bool,
}

impl GitHubClient {
    /// Marks pull request `number` of `repo`, an `owner/name`, ready for
    /// review. One that is open and no longer a draft is left as it is.
    ///
    /// # Errors
    ///
    /// Returns [`GitHubError::NotOpen`] for a merged or closed pull request,
    /// or another error when GitHub cannot find it or refuses the change, as
    /// it does for a token without write access to pull requests.
    pub async fn mark_ready(&self, repo: &str, number: u64) -> Result<(), GitHubError> {
        let (owner, name) = repo
            .split_once('/')
            .ok_or(GitHubError::MissingData("repository"))?;
        let found: Found = self
            .graphql
            .post_document(
                DOCUMENT,
                "FindDraft",
                FindVariables {
                    owner,
                    name,
                    number,
                },
            )
            .await?;
        let pr = found
            .repository
            .and_then(|repository| repository.pull_request)
            .ok_or(GitHubError::MissingData("pull request"))?;
        if pr.state != State::Open {
            return Err(GitHubError::NotOpen { number });
        }
        if !pr.is_draft {
            return Ok(());
        }
        let marked: Marked = self
            .graphql
            .post_document(DOCUMENT, "MarkReady", MarkVariables { id: &pr.id })
            .await?;
        let still_draft = marked
            .mark_pull_request_ready_for_review
            .and_then(|payload| payload.pull_request)
            .ok_or(GitHubError::MissingData("the pull request marked ready"))?
            .is_draft;
        if still_draft {
            return Err(GitHubError::StillDraft { number });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::http_client;
    use claims::{assert_err, assert_ok};
    use reqwest::Url;
    use rstest::rstest;
    use serde_json::{Value, json};
    use std::assert_matches;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_json, header, method, path},
    };

    async fn mount(
        server: &MockServer,
        operation: &str,
        variables: Value,
        response: Value,
        calls: u64,
    ) {
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(header("Authorization", "Bearer fixture-token"))
            .and(body_json(json!({
                "query": DOCUMENT,
                "operationName": operation,
                "variables": variables,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(response))
            .expect(calls)
            .mount(server)
            .await;
    }

    /// Marks relay#41 ready, which GitHub reports as `state` and `is_draft`,
    /// answering the mutation with `marked` when it is expected
    async fn mark(state: &str, is_draft: bool, marked: Option<Value>) -> Result<(), GitHubError> {
        let server = MockServer::start().await;
        mount(
            &server,
            "FindDraft",
            json!({"owner": "paper-grove", "name": "relay", "number": 41}),
            json!({"data": {"repository": {"pullRequest": {
                "id": "PR_relay41", "state": state, "isDraft": is_draft,
            }}}}),
            1,
        )
        .await;
        let calls = u64::from(marked.is_some());
        mount(
            &server,
            "MarkReady",
            json!({"id": "PR_relay41"}),
            marked.unwrap_or_default(),
            calls,
        )
        .await;
        let client = assert_ok!(GitHubClient::new(
            assert_ok!(http_client()),
            "fixture-token",
            &assert_ok!(Url::parse(&server.uri())),
            "paper-grove".to_owned(),
            "fern-owl".to_owned(),
            Vec::new(),
        ));
        client.mark_ready("paper-grove/relay", 41).await
    }

    fn marked(is_draft: bool) -> Value {
        json!({"data": {"markPullRequestReadyForReview": {"pullRequest": {"isDraft": is_draft}}}})
    }

    #[rstest]
    #[case::draft(true, Some(marked(false)))]
    #[case::ready_already(false, None)]
    #[tokio::test]
    async fn marks_only_drafts(#[case] is_draft: bool, #[case] response: Option<Value>) {
        assert_ok!(mark("OPEN", is_draft, response).await);
    }

    #[rstest]
    #[case::merged("MERGED", None, |error| assert_matches!(error, GitHubError::NotOpen { number: 41 }))]
    #[case::unchanged("OPEN", Some(marked(true)), |error| assert_matches!(error, GitHubError::StillDraft { number: 41 }))]
    #[case::read_only_token(
        "OPEN",
        Some(json!({"data": null, "errors": [{"type": "FORBIDDEN", "message": "Resource not accessible by personal access token"}]})),
        |error| assert_matches!(error, GitHubError::GraphQl { .. })
    )]
    #[tokio::test]
    async fn reports_why_a_draft_was_not_marked(
        #[case] state: &str,
        #[case] response: Option<Value>,
        #[case] verify_error: impl FnOnce(GitHubError),
    ) {
        verify_error(assert_err!(mark(state, true, response).await));
    }
}
