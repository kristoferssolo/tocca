use crate::{
    domain::{
        Checks, Message, Person, PrRole, PrState, PullRequest, ReviewDecision, Staging, TicketKey,
    },
    sources::github::{GitHubError, markdown},
};
use jiff::Timestamp;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestNode {
    pub id: String,
    pub author: Option<Actor>,
    pub state: State,
    pub merged_at: Option<Timestamp>,
    pub review_threads: Option<Page<ReviewThread>>,
    /// Each reviewer's latest review, fetched with the review threads
    latest_reviews: Option<ReviewConnection>,
    repository: Repository,
    number: u64,
    title: String,
    url: String,
    /// GitHub-flavored Markdown, empty when the pull request has none
    #[serde(default)]
    body: String,
    is_draft: bool,
    head_ref_name: String,
    base_ref_name: String,
    updated_at: Timestamp,
    review_decision: Option<Decision>,
    status_check_rollup: Option<StatusCheckRollup>,
}

impl PullRequestNode {
    /// The repository's default branch when this PR targets it
    pub fn default_branch_base(&self) -> Option<&str> {
        self.repository
            .default_branch_ref
            .as_ref()
            .map(|branch| branch.name.as_str())
            .filter(|&name| name == self.base_ref_name)
    }

    /// Converts the node with [`Staging::Untracked`]; the caller resolves staging
    pub fn into_pull_request(
        self,
        role: PrRole,
        login: &str,
        ticket_projects: &[&str],
        threads: Vec<ReviewThread>,
    ) -> PullRequest {
        let state = match self.state {
            State::Open if self.is_draft => PrState::Draft,
            State::Open => PrState::Open,
            State::Merged => PrState::Merged,
            State::Closed => PrState::Closed,
        };
        let checks = match self.status_check_rollup.map(|rollup| rollup.state) {
            Some(Status::Success) => Checks::Passing,
            Some(Status::Pending | Status::Expected) => Checks::Pending,
            Some(Status::Error | Status::Failure) => Checks::Failing,
            None => Checks::None,
        };
        let review = match self.review_decision {
            Some(Decision::Approved) => ReviewDecision::Approved,
            Some(Decision::ChangesRequested) => ReviewDecision::ChangesRequested,
            Some(Decision::ReviewRequired) | None => ReviewDecision::Pending,
        };
        let ticket = TicketKey::find_in(&self.head_ref_name, ticket_projects)
            .or_else(|| TicketKey::find_in(&self.title, ticket_projects));
        let (unanswered, reviewed_at) = if role == PrRole::Author {
            let unanswered = threads
                .into_iter()
                .filter_map(|thread| thread.unanswered(login))
                .collect();
            let reviewed_at = self
                .latest_reviews
                .and_then(|reviews| reviews.nodes)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|review| {
                    !review
                        .author
                        .as_ref()
                        .is_some_and(|author| author.is(login))
                })
                .filter_map(|review| review.submitted_at)
                .max();
            (unanswered, reviewed_at)
        } else {
            (Vec::new(), None)
        };

        PullRequest {
            repo: self.repository.name_with_owner,
            number: self.number,
            title: self.title,
            url: self.url,
            description: markdown::to_mrkdwn(&self.body),
            author: Actor::person(self.author),
            role,
            state,
            checks,
            review,
            unanswered,
            reviewed_at,
            ticket,
            updated_at: self.updated_at,
            merged_at: self.merged_at,
            head_branch: self.head_ref_name,
            base_branch: self.base_ref_name,
            staging: Staging::Untracked,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    name_with_owner: String,
    /// `None` for an empty repository
    default_branch_ref: Option<BranchRef>,
}

#[derive(Deserialize)]
struct BranchRef {
    name: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum State {
    Open,
    Merged,
    Closed,
}

#[derive(Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Decision {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

#[derive(Deserialize)]
struct StatusCheckRollup {
    state: Status,
}

#[derive(Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Status {
    Error,
    Expected,
    Failure,
    Pending,
    Success,
}

#[derive(Deserialize)]
pub struct Actor {
    login: String,
    name: Option<String>,
}

impl Actor {
    pub fn is(&self, login: &str) -> bool {
        self.login.eq_ignore_ascii_case(login)
    }

    fn person(actor: Option<Self>) -> Person {
        actor.map_or_else(
            || Person {
                id: "ghost".to_owned(),
                name: "Deleted GitHub user".to_owned(),
            },
            |actor| Person {
                name: actor
                    .name
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| actor.login.clone()),
                id: actor.login,
            },
        )
    }
}

/// REST response listing a workflow's runs, newest first
#[derive(Deserialize)]
pub struct WorkflowRuns {
    workflow_runs: Vec<WorkflowRun>,
}

#[derive(Deserialize)]
struct WorkflowRun {
    created_at: Timestamp,
}

impl WorkflowRuns {
    pub fn latest_created_at(&self) -> Option<Timestamp> {
        self.workflow_runs.first().map(|run| run.created_at)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    pub nodes: Option<Vec<Option<T>>>,
    pub page_info: PageInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

impl PageInfo {
    pub fn next_cursor(self, current: Option<&str>) -> Result<Option<String>, GitHubError> {
        if !self.has_next_page {
            return Ok(None);
        }
        self.end_cursor
            .filter(|cursor| !cursor.is_empty() && Some(cursor.as_str()) != current)
            .map(Some)
            .ok_or(GitHubError::InvalidCursor)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewThread {
    is_resolved: bool,
    comments: CommentConnection,
}

impl ReviewThread {
    fn unanswered(self, login: &str) -> Option<Message> {
        if self.is_resolved {
            return None;
        }
        let comment = self.comments.nodes?.into_iter().flatten().next()?;
        if comment
            .author
            .as_ref()
            .is_some_and(|author| author.is(login))
        {
            return None;
        }
        Some(Message {
            author: Actor::person(comment.author),
            from_me: false,
            mentions_me: mentions(&comment.body_text, login),
            text: comment.body_text,
            at: comment.created_at,
            url: Some(comment.url),
        })
    }
}

/// Whether `text` mentions `login` as `@login`, in any case and not as part
/// of a longer login or an email address
fn mentions(text: &str, login: &str) -> bool {
    text.match_indices('@').any(|(at, _)| {
        let before = text.get(..at).and_then(|before| before.chars().next_back());
        let rest = text.get(at..).and_then(|rest| rest.strip_prefix('@'));
        let (Some(name), Some(after)) = (
            rest.and_then(|rest| rest.get(..login.len())),
            rest.and_then(|rest| rest.get(login.len()..)),
        ) else {
            return false;
        };
        let continues = after
            .chars()
            .next()
            .is_some_and(|next| next.is_ascii_alphanumeric() || matches!(next, '-' | '_'));
        !before.is_some_and(char::is_alphanumeric) && !continues && name.eq_ignore_ascii_case(login)
    })
}

#[derive(Deserialize)]
struct ReviewConnection {
    nodes: Option<Vec<Option<Review>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Review {
    author: Option<Actor>,
    /// `None` while the review is pending
    submitted_at: Option<Timestamp>,
}

#[derive(Deserialize)]
struct CommentConnection {
    nodes: Option<Vec<Option<Comment>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Comment {
    author: Option<Actor>,
    body_text: String,
    created_at: Timestamp,
    url: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::github::graphql::SearchData;
    use claims::{assert_ok, assert_some, assert_some_eq};
    use rstest::rstest;
    use serde_json::Value;

    #[rstest]
    fn maps_an_authored_pr_and_only_its_unanswered_reviews() {
        let fixture = include_str!("../../../tests/fixtures/github/authored.json");
        let envelope: Value = assert_ok!(serde_json::from_str(fixture));
        let data: SearchData = assert_ok!(serde_json::from_value(envelope["data"].clone()));
        let mut node = assert_some!(
            assert_some!(data.search.page.nodes)
                .into_iter()
                .flatten()
                .next()
        );
        let threads = assert_some!(assert_some!(node.review_threads.take()).nodes)
            .into_iter()
            .flatten()
            .collect();

        let pr = node.into_pull_request(PrRole::Author, "fern-owl", &["APP"], threads);
        assert_eq!(pr.author.name, "Fern Owl");
        assert_eq!(pr.head_branch, "feature/app-214-delivery");
        assert_eq!(pr.base_branch, "main");
        assert_some_eq!(pr.ticket.as_ref().map(TicketKey::as_str), "APP-214");
        assert_eq!(
            pr.reviewed_at,
            Some(assert_ok!("2026-07-26T11:00:00Z".parse())),
            "the latest review by someone else, not the user's own or a pending one"
        );
        assert_eq!(
            pr.unanswered,
            [Message {
                author: Person {
                    id: "moss-tern".to_owned(),
                    name: "moss-tern".to_owned()
                },
                from_me: false,
                text: "Can we retry after a timeout?".to_owned(),
                at: assert_ok!("2026-07-26T10:30:00Z".parse()),
                url: Some(
                    "https://github.com/paper-grove/relay/pull/41#discussion_r811".to_owned()
                ),
                mentions_me: false,
            }],
        );
    }

    #[rstest]
    #[case::plain("@samb can you check?", true)]
    #[case::any_case("thanks @SamB.", true)]
    #[case::longer_login("@samb-bot ran", false)]
    #[case::email("mail sam@samb.dev", false)]
    #[case::non_ascii_after_at("@ŝamb hi", false)]
    #[case::absent("looks good", false)]
    fn mentions_match_the_whole_login(#[case] text: &str, #[case] expected: bool) {
        assert_eq!(mentions(text, "samb"), expected);
    }
}
