use crate::{
    domain::{
        Checks, Message, Person, PrRole, PrState, PullRequest, ReviewDecision, ReviewState,
        Reviewer, Staging, TicketKey,
    },
    mrkdwn::push_escaped,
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
    /// Each reviewer's latest approval or request for changes, which stands
    /// when they only comment afterwards
    latest_opinionated_reviews: Option<OpinionConnection>,
    /// Who still has to review, or review again
    review_requests: Option<RequestConnection>,
    /// The user's latest review that was not only a comment, fetched for
    /// others' pull requests
    my_verdict: Option<VerdictConnection>,
    /// The user's latest review of any kind, fetched for others' pull requests
    my_latest_review: Option<ReviewConnection>,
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
        let approved_by_me = self
            .my_verdict
            .and_then(|reviews| reviews.nodes)
            .into_iter()
            .flatten()
            .flatten()
            .any(|review| review.state == VerdictState::Approved);
        let my_reviewed_at = self
            .my_latest_review
            .and_then(|reviews| reviews.nodes)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|review| review.submitted_at)
            .max();
        let ticket = TicketKey::find_in(&self.head_ref_name, ticket_projects)
            .or_else(|| TicketKey::find_in(&self.title, ticket_projects));
        let reviewers = if role == PrRole::Author {
            reviewers(
                login,
                self.review_requests,
                self.latest_opinionated_reviews,
                self.latest_reviews.as_ref(),
            )
        } else {
            Vec::new()
        };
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
            description: if self.body.is_empty() {
                String::new()
            } else {
                markdown::to_mrkdwn(&self.body)
            },
            author: Actor::person(self.author),
            role,
            state,
            checks,
            review,
            unanswered,
            reviewers,
            reviewed_at,
            approved_by_me,
            my_reviewed_at,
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
    /// Only fetched where bots are told apart
    #[serde(rename = "__typename")]
    kind: Option<String>,
}

impl Actor {
    pub fn is(&self, login: &str) -> bool {
        self.login.eq_ignore_ascii_case(login)
    }

    fn is_bot(&self) -> bool {
        self.kind.as_deref() == Some("Bot")
    }

    pub fn person(actor: Option<Self>) -> Person {
        actor.map_or_else(
            || Person {
                id: "ghost".to_owned(),
                name: "Deleted GitHub user".to_owned(),
            },
            |actor| person(actor.login, actor.name),
        )
    }
}

/// A GitHub user, called by their login when they set no name
fn person(login: String, name: Option<String>) -> Person {
    Person {
        name: name
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| login.clone()),
        id: login,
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
        let text = comment.text();
        Some(Message {
            author: Actor::person(comment.author),
            from_me: false,
            mentions_me: mentions(&comment.body_text, login),
            text,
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
struct OpinionConnection {
    nodes: Option<Vec<Option<Opinion>>>,
}

#[derive(Deserialize)]
struct Opinion {
    author: Option<Actor>,
    state: VerdictState,
}

#[derive(Deserialize)]
struct RequestConnection {
    nodes: Option<Vec<Option<ReviewRequest>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewRequest {
    requested_reviewer: Option<RequestedReviewer>,
}

/// A user, or empty for a team or a bot
#[derive(Deserialize)]
struct RequestedReviewer {
    login: Option<String>,
    name: Option<String>,
}

/// The people in a review of the user's pull request: those asked first, then
/// those who reviewed and were not asked again. Bots and `login` are left out.
fn reviewers(
    login: &str,
    requests: Option<RequestConnection>,
    opinions: Option<OpinionConnection>,
    reviews: Option<&ReviewConnection>,
) -> Vec<Reviewer> {
    let mut found = requests
        .and_then(|requests| requests.nodes)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|request| {
            let RequestedReviewer { login, name } = request.requested_reviewer?;
            Some(Reviewer {
                person: person(login?, name),
                state: ReviewState::Waiting,
            })
        })
        .collect::<Vec<_>>();
    let opinions = opinions
        .and_then(|opinions| opinions.nodes)
        .into_iter()
        .flatten()
        .flatten()
        .collect::<Vec<_>>();
    let reviewed = reviews
        .and_then(|reviews| reviews.nodes.as_ref())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|review| review.submitted_at.is_some())
        .filter_map(|review| review.author.as_ref())
        .filter(|author| !author.is(login) && !author.is_bot());
    for author in reviewed {
        if found.iter().any(|reviewer| author.is(&reviewer.person.id)) {
            continue;
        }
        let opinion = opinions.iter().find(|opinion| {
            opinion
                .author
                .as_ref()
                .is_some_and(|by| by.is(&author.login))
        });
        found.push(Reviewer {
            person: person(author.login.clone(), author.name.clone()),
            state: match opinion.map(|opinion| &opinion.state) {
                Some(VerdictState::Approved) => ReviewState::Approved,
                Some(VerdictState::ChangesRequested) => ReviewState::ChangesRequested,
                Some(VerdictState::Dismissed) | None => ReviewState::Commented,
            },
        });
    }
    found
}

#[derive(Deserialize)]
struct VerdictConnection {
    nodes: Option<Vec<Option<Verdict>>>,
}

#[derive(Deserialize)]
struct Verdict {
    state: VerdictState,
}

#[derive(PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum VerdictState {
    Approved,
    ChangesRequested,
    Dismissed,
}

#[derive(Deserialize)]
struct CommentConnection {
    nodes: Option<Vec<Option<Comment>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Comment {
    author: Option<Actor>,
    /// Markdown, as written
    body: String,
    /// The text GitHub shows, without addresses of links
    body_text: String,
    /// The diff up to the last line the comment is on, in the commit it was
    /// written on
    diff_hunk: String,
    /// The first line of a comment on several lines, in that commit
    original_start_line: Option<usize>,
    /// The last line the comment is on, in that commit, or `None` for a
    /// comment on the whole file
    original_line: Option<usize>,
    created_at: Timestamp,
    url: String,
}

impl Comment {
    /// The comment as mrkdwn, or the text GitHub shows when the Markdown
    /// holds nothing but HTML, which the converter drops.
    fn text(&self) -> String {
        let commented = if self.body.contains("suggestion") {
            self.commented_lines()
        } else {
            Vec::new()
        };
        let text = markdown::comment_to_mrkdwn(&self.body, &commented);
        if !text.is_empty() || self.body_text.trim().is_empty() {
            return text;
        }
        let mut escaped = String::with_capacity(self.body_text.len());
        push_escaped(&mut escaped, self.body_text.trim());
        escaped
    }

    /// The text of the lines the comment is on, the ones a suggestion in it
    /// replaces: the last lines of the new side of its diff hunk. Empty for a
    /// comment on the whole file or on removed lines, which take no
    /// suggestion.
    fn commented_lines(&self) -> Vec<&str> {
        let Some(last) = self.original_line else {
            return Vec::new();
        };
        let count = last
            .saturating_sub(self.original_start_line.unwrap_or(last))
            .saturating_add(1);
        let lines = self
            .diff_hunk
            .lines()
            .filter(|line| !line.starts_with("@@") && !line.starts_with('\\'));
        if lines
            .clone()
            .next_back()
            .is_none_or(|line| line.starts_with('-'))
        {
            return Vec::new();
        }
        let mut new_side = lines
            .rev()
            .filter_map(|line| line.strip_prefix([' ', '+']))
            .take(count)
            .collect::<Vec<_>>();
        new_side.reverse();
        new_side
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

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

    fn comment(diff_hunk: &str, start: Option<usize>, line: Option<usize>) -> Comment {
        Comment {
            author: None,
            body: String::new(),
            body_text: String::new(),
            diff_hunk: diff_hunk.to_owned(),
            original_start_line: start,
            original_line: line,
            created_at: Timestamp::UNIX_EPOCH,
            url: String::new(),
        }
    }

    const HUNK: &str = "@@ -20,4 +20,4 @@ def settings():\n     sentry_sdk.init(\n-        dsn=OLD,\n+        dsn=DSN,\n         data_collection={},";

    #[test]
    fn html_only_comments_fall_back_to_the_shown_text() {
        let mut comment = comment(HUNK, None, Some(23));
        comment.body = "<details><summary>Why</summary>a < b</details>".to_owned();
        comment.body_text = "Why\na < b".to_owned();
        assert_eq!(comment.text(), "Why\na &lt; b");
    }

    #[test]
    fn markdown_comments_skip_the_shown_text() {
        let mut comment = comment(HUNK, None, Some(23));
        comment.body = "Use `x`".to_owned();
        comment.body_text = "Use x".to_owned();
        assert_eq!(comment.text(), "Use `x`");
    }

    #[rstest]
    #[case::one_line(HUNK, None, Some(23), &["        data_collection={},"])]
    #[case::several_lines(
        HUNK,
        Some(21),
        Some(23),
        &["    sentry_sdk.init(", "        dsn=DSN,", "        data_collection={},"]
    )]
    #[case::more_than_the_hunk(HUNK, Some(1), Some(23), &["    sentry_sdk.init(", "        dsn=DSN,", "        data_collection={},"])]
    #[case::removed_line("@@ -1,2 +1,1 @@\n a\n-b", None, Some(2), &[])]
    #[case::no_newline_marker("@@ -1 +1 @@\n-a\n+b\n\\ No newline at end of file", None, Some(1), &["b"])]
    #[case::whole_file("", None, None, &[])]
    fn commented_lines_come_from_the_new_side_of_the_hunk(
        #[case] hunk: &str,
        #[case] start: Option<usize>,
        #[case] line: Option<usize>,
        #[case] expected: &[&str],
    ) {
        assert_eq!(comment(hunk, start, line).commented_lines(), expected);
    }
}
