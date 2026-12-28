//! Who can review the user's pull requests, and asking them to

use crate::{
    domain::{Person, ReviewerChange, ReviewerOptions},
    sources::github::{
        GitHubClient, GitHubError,
        model::{Actor, Page},
    },
};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use std::{cmp::Reverse, collections::HashSet};
use tokio::try_join;

/// Kept apart from the sync queries, as it only runs when a choice shows
const DOCUMENT: &str = include_str!("reviewers.graphql");

/// How many of the latest pull requests with a review request decide who the
/// user usually asks
const HABIT: usize = 10;

#[derive(Serialize)]
struct AskedVariables<'a> {
    query: &'a str,
    cursor: Option<&'a str>,
}

#[derive(Serialize)]
struct UserVariables<'a> {
    owner: &'a str,
    name: &'a str,
    cursor: Option<&'a str>,
}

#[derive(Deserialize)]
struct History {
    search: Page<Asked>,
}

#[derive(Deserialize)]
struct Connection<T> {
    nodes: Option<Vec<Option<T>>>,
}

impl<T> Connection<T> {
    fn into_items(self) -> impl Iterator<Item = T> {
        self.nodes.into_iter().flatten().flatten()
    }
}

#[derive(Deserialize)]
struct Users {
    repository: Option<UserRepository>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UserRepository {
    assignable_users: Page<Actor>,
}

/// One of the user's pull requests with everyone asked to review it
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Asked {
    timeline_items: Connection<Request>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    actor: Option<Login>,
    requested_reviewer: Option<Login>,
}

#[derive(Deserialize)]
struct Login {
    /// `None` for a team, which has none
    login: Option<String>,
}

#[derive(Serialize)]
struct Reviewers<'a> {
    reviewers: &'a [String],
}

/// The logins one pull request asked, each once
type Logins = HashSet<String>;

impl Asked {
    /// Whom the user `login` asked
    fn by(self, login: &str) -> Logins {
        self.timeline_items
            .into_items()
            .filter(|request| {
                request
                    .actor
                    .as_ref()
                    .and_then(|actor| actor.login.as_deref())
                    .is_some_and(|actor| actor.eq_ignore_ascii_case(login))
            })
            .filter_map(|request| request.requested_reviewer?.login)
            .collect()
    }
}

/// Splits `people` into those asked on at least half of the pull requests in
/// `asked`, most often first, and the others
fn options(people: Vec<Person>, asked: &[Logins]) -> ReviewerOptions {
    let times = |person: &Person| {
        asked
            .iter()
            .filter(|asked| asked.contains(&person.id))
            .count()
    };
    let (mut usual, mut others): (Vec<_>, Vec<_>) = people.into_iter().partition(|person| {
        let times = times(person);
        times > 0 && times.saturating_mul(2) >= asked.len()
    });
    usual.sort_by_cached_key(|person| (Reverse(times(person)), person.name.to_lowercase()));
    others.sort_by_cached_key(|person| person.name.to_lowercase());
    ReviewerOptions { usual, others }
}

impl GitHubClient {
    /// Who can review pull requests of `repo`, an `owner/name`, with the
    /// people the user usually asks there first. Without any request there,
    /// their other repositories decide.
    ///
    /// # Errors
    ///
    /// Returns an error when GitHub cannot find the repository or be reached.
    pub async fn reviewer_options(&self, repo: &str) -> Result<ReviewerOptions, GitHubError> {
        let in_repo = format!("repo:{repo}");
        let (people, mut asked) =
            try_join!(self.assignable_users(repo), self.latest_asked(&in_repo))?;
        if asked.is_empty() {
            let anywhere = format!("org:{}", self.organization);
            asked = self.latest_asked(&anywhere).await?;
        }
        Ok(options(people, &asked))
    }

    /// Whom the user asked on each of their [`HABIT`] latest pull requests
    /// with a review request in `scope`, a search qualifier
    async fn latest_asked(&self, scope: &str) -> Result<Vec<Logins>, GitHubError> {
        let query = format!("{scope} is:pr author:{} sort:created-desc", self.login);
        let mut asked = Vec::with_capacity(HABIT);
        let mut cursor = None;
        loop {
            let history: History = self
                .graphql
                .post_document(
                    DOCUMENT,
                    "ReviewersAsked",
                    AskedVariables {
                        query: &query,
                        cursor: cursor.as_deref(),
                    },
                )
                .await?;
            asked.extend(
                history
                    .search
                    .nodes
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|pr| pr.by(&self.login))
                    .filter(|logins| !logins.is_empty())
                    .take(HABIT.saturating_sub(asked.len())),
            );
            if asked.len() >= HABIT {
                return Ok(asked);
            }
            cursor = history.search.page_info.next_cursor(cursor.as_deref())?;
            if cursor.is_none() {
                return Ok(asked);
            }
        }
    }

    /// Everyone GitHub accepts as a reviewer in `repo`, except the user
    async fn assignable_users(&self, repo: &str) -> Result<Vec<Person>, GitHubError> {
        let (owner, name) = split(repo)?;
        let mut people = Vec::new();
        let mut cursor = None;
        loop {
            let users: Users = self
                .graphql
                .post_document(
                    DOCUMENT,
                    "AssignableUsers",
                    UserVariables {
                        owner,
                        name,
                        cursor: cursor.as_deref(),
                    },
                )
                .await?;
            let page = users
                .repository
                .ok_or(GitHubError::MissingData("repository"))?
                .assignable_users;
            people.extend(
                page.nodes
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|user| !user.is(&self.login))
                    .map(|user| Actor::person(Some(user))),
            );
            cursor = page.page_info.next_cursor(cursor.as_deref())?;
            if cursor.is_none() {
                return Ok(people);
            }
        }
    }

    /// Asks people to review pull request `number` of `repo`, an
    /// `owner/name`, and takes requests back, as `change` says
    ///
    /// # Errors
    ///
    /// Returns an error when GitHub refuses the change, as it does for a token
    /// without write access to pull requests. People may have been asked
    /// already when taking requests back fails.
    pub async fn change_reviewers(
        &self,
        repo: &str,
        number: u64,
        change: &ReviewerChange,
    ) -> Result<(), GitHubError> {
        let (owner, name) = split(repo)?;
        let number = number.to_string();
        for (method, reviewers) in [
            (Method::POST, &change.ask),
            (Method::DELETE, &change.withdraw),
        ] {
            if reviewers.is_empty() {
                continue;
            }
            let segments = [
                "repos",
                owner,
                name,
                "pulls",
                &number,
                "requested_reviewers",
            ];
            self.graphql
                .send(method, &segments, &Reviewers { reviewers })
                .await?;
        }
        Ok(())
    }
}

fn split(repo: &str) -> Result<(&str, &str), GitHubError> {
    repo.split_once('/')
        .ok_or(GitHubError::MissingData("repository"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::http_client;
    use claims::{assert_err, assert_ok};
    use reqwest::{StatusCode, Url};
    use rstest::rstest;
    use serde_json::{Value, json};
    use std::assert_matches;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_json, header, method, path},
    };

    fn client(server: &MockServer) -> GitHubClient {
        assert_ok!(GitHubClient::new(
            assert_ok!(http_client()),
            "fixture-token",
            &assert_ok!(Url::parse(&server.uri())),
            "paper-grove".to_owned(),
            "fern-owl".to_owned(),
            Vec::new(),
        ))
    }

    /// A pull request on which `actor` asked `reviewers`
    fn asked(actor: &str, reviewers: &[&str]) -> Value {
        let requests = reviewers
            .iter()
            .map(|login| json!({"actor": {"login": actor}, "requestedReviewer": {"login": login}}))
            .collect::<Vec<_>>();
        json!({"timelineItems": {"nodes": requests}})
    }

    fn ids(people: &[Person]) -> Vec<&str> {
        people.iter().map(|person| person.id.as_str()).collect()
    }

    async fn mount(server: &MockServer, operation: &str, variables: Value, data: Value) {
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(body_json(json!({
                "query": DOCUMENT,
                "operationName": operation,
                "variables": variables,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": data})))
            .expect(1)
            .mount(server)
            .await;
    }

    #[rstest]
    #[case::asked_on_at_least_half_of_the_repos_requests(
        vec![
            asked("fern-owl", &["moss-tern", "reed-heron"]),
            asked("Fern-Owl", &["moss-tern", "gone-user"]),
            asked("fern-owl", &[]),
            asked("fern-owl", &["moss-tern", "reed-heron", "pine-wren"]),
        ],
        1,
        &["moss-tern", "reed-heron"],
        &["pine-wren"]
    )]
    #[case::a_full_history_stops_the_search(
        [vec![asked("fern-owl", &["moss-tern"]); 10], vec![asked("fern-owl", &["reed-heron"]); 20]].concat(),
        1,
        &["moss-tern"],
        &["pine-wren", "reed-heron"]
    )]
    #[case::other_repos_decide_without_requests_there(
        vec![asked("moss-tern", &["reed-heron"])],
        2,
        &["pine-wren"],
        &["moss-tern", "reed-heron"]
    )]
    #[case::a_requested_team_is_left_out(
        vec![
            json!({"timelineItems": {"nodes": [
                {"actor": {"login": "fern-owl"}, "requestedReviewer": {}},
            ]}}),
            asked("fern-owl", &["reed-heron"]),
        ],
        1,
        &["reed-heron"],
        &["moss-tern", "pine-wren"]
    )]
    #[tokio::test]
    async fn usual_reviewers_come_from_the_users_own_requests(
        #[case] in_repository: Vec<Value>,
        #[case] scopes: usize,
        #[case] usual: &[&str],
        #[case] others: &[&str],
    ) {
        let server = MockServer::start().await;
        // The first page of the repository never asks anyone, as when the
        // user long merged without reviews there
        let quiet = vec![asked("fern-owl", &[]); 50];
        let full = in_repository.len() >= HABIT;
        let searches = [
            ("repo:paper-grove/relay", None, Some("prs-1"), quiet),
            (
                "repo:paper-grove/relay",
                Some("prs-1"),
                full.then_some("prs-2"),
                in_repository,
            ),
            (
                "org:paper-grove",
                None,
                None,
                vec![asked("fern-owl", &["pine-wren"])],
            ),
        ];
        for (scope, cursor, next, nodes) in searches.into_iter().take(scopes.saturating_add(1)) {
            mount(
                &server,
                "ReviewersAsked",
                json!({
                    "query": format!("{scope} is:pr author:fern-owl sort:created-desc"),
                    "cursor": cursor,
                }),
                json!({"search": {
                    "pageInfo": {"hasNextPage": next.is_some(), "endCursor": next},
                    "nodes": nodes,
                }}),
            )
            .await;
        }
        for (cursor, next, users) in [
            (
                None,
                Some("users-1"),
                json!([{"login": "Fern-Owl", "name": "Fern Owl"}, {"login": "reed-heron", "name": "Reed Heron"}]),
            ),
            (
                Some("users-1"),
                None,
                json!([{"login": "moss-tern", "name": null}, {"login": "pine-wren", "name": "Pine Wren"}]),
            ),
        ] {
            mount(
                &server,
                "AssignableUsers",
                json!({"owner": "paper-grove", "name": "relay", "cursor": cursor}),
                json!({"repository": {"assignableUsers": {
                    "pageInfo": {"hasNextPage": next.is_some(), "endCursor": next},
                    "nodes": users,
                }}}),
            )
            .await;
        }

        let options = assert_ok!(client(&server).reviewer_options("paper-grove/relay").await);

        assert_eq!(ids(&options.usual), usual);
        assert_eq!(ids(&options.others), others);
    }

    #[rstest]
    #[case::asks_and_withdraws(201, &["moss-tern"], &["reed-heron"], [1, 1])]
    #[case::asks_only(201, &["moss-tern"], &[], [1, 0])]
    #[case::stops_when_asking_fails(403, &["moss-tern"], &["reed-heron"], [1, 0])]
    #[tokio::test]
    async fn changes_go_out_as_one_request_each(
        #[case] status: u16,
        #[case] ask: &[&str],
        #[case] withdraw: &[&str],
        #[case] calls: [u64; 2],
    ) {
        let server = MockServer::start().await;
        for ((verb, status), (logins, calls)) in [("POST", status), ("DELETE", 200)]
            .into_iter()
            .zip([ask, withdraw].into_iter().zip(calls))
        {
            Mock::given(method(verb))
                .and(path(
                    "/repos/paper-grove/relay/pulls/41/requested_reviewers",
                ))
                .and(header("Authorization", "Bearer fixture-token"))
                .and(body_json(json!({"reviewers": logins})))
                .respond_with(ResponseTemplate::new(status).set_body_json(json!({"number": 41})))
                .expect(calls)
                .mount(&server)
                .await;
        }
        let owned = |logins: &[&str]| logins.iter().copied().map(str::to_owned).collect();
        let change = ReviewerChange {
            ask: owned(ask),
            withdraw: owned(withdraw),
        };

        let changed = client(&server)
            .change_reviewers("paper-grove/relay", 41, &change)
            .await;

        if status == 201 {
            assert_ok!(changed);
        } else {
            assert_matches!(
                assert_err!(changed),
                GitHubError::Http(StatusCode::FORBIDDEN)
            );
        }
    }
}
