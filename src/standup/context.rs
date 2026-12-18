use crate::domain::{
    Awaited, AwaitedKind, Context, PrRole, PrState, PullRequest, SlackThread, StatusCategory,
    Thread, Ticket, TicketLink,
};
use jiff::Timestamp;

/// What a ticket or pull request of a settled work item shows was done
enum Done {
    /// Inside the reporting window
    Recent(String),
    /// Before the window, where an earlier standup covered it
    Earlier,
}

/// What settled `thread` reports as done between `start` and `end`, the time
/// it settled.
///
/// An item settles again whenever the user dismisses it, so its tickets and
/// pull requests are dated by their own times. Nothing is reported when they
/// all finished before `start`, whatever was said in Slack since. A ticket of
/// merged work adds nothing either: the merge reports the work, and the
/// ticket often closes much later.
pub fn settled_details(thread: &Thread, start: Timestamp, end: Timestamp) -> Vec<String> {
    let is_merged = thread.contexts.iter().any(|context| {
        matches!(
            &context.context,
            Context::PullRequest(pr) if pr.role == PrRole::Author && pr.state == PrState::Merged
        )
    });
    let mut details = Vec::new();
    let mut said = Vec::new();
    let mut finished_earlier = false;
    for context in &thread.contexts {
        let done = match &context.context {
            Context::Ticket(ticket) if !is_merged => ticket_done(ticket),
            Context::PullRequest(pr) => pull_request_done(pr),
            Context::Slack(slack) => {
                said.extend(said_in_slack(slack, start, end));
                None
            }
            Context::Ticket(_) | Context::Note(_) => None,
        };
        match done.and_then(|(at, detail)| dated(at, detail, start, end)) {
            Some(Done::Recent(detail)) => details.push(detail),
            Some(Done::Earlier) => finished_earlier = true,
            None => {}
        }
    }
    if details.is_empty() && finished_earlier {
        return details;
    }
    details.append(&mut said);
    if details.is_empty() {
        details.push("Thread marked settled".to_owned());
    }
    details
}

fn dated(at: Timestamp, detail: String, start: Timestamp, end: Timestamp) -> Option<Done> {
    (at <= end).then(|| {
        if at > start {
            Done::Recent(detail)
        } else {
            Done::Earlier
        }
    })
}

/// Jira does not say when the status changed, so the last change dates it
fn ticket_done(ticket: &Ticket) -> Option<(Timestamp, String)> {
    (ticket.category == StatusCategory::Done).then(|| {
        (
            ticket.updated_at,
            format!(
                "Assigned ticket status is {}: {}",
                ticket.status, ticket.summary,
            ),
        )
    })
}

fn pull_request_done(pr: &PullRequest) -> Option<(Timestamp, String)> {
    match (pr.role, pr.state) {
        (PrRole::Author, PrState::Merged) => Some((
            pr.merged_at.unwrap_or(pr.updated_at),
            format!("My pull request was merged: {}", pr.title),
        )),
        (PrRole::Author, PrState::Closed) => Some((
            pr.updated_at,
            format!("My pull request was closed: {}", pr.title),
        )),
        (PrRole::Reviewer { requested: false }, _) => Some((
            pr.updated_at,
            format!("I reviewed someone else's pull request: {}", pr.title),
        )),
        _ => None,
    }
}

fn said_in_slack(slack: &SlackThread, start: Timestamp, end: Timestamp) -> Option<String> {
    let message = slack
        .messages
        .iter()
        .rev()
        .find(|message| start < message.at && message.at <= end)?;
    let speaker = if message.from_me { "I" } else { "Someone else" };
    Some(format!("{speaker} wrote in Slack: {}", message.text))
}

pub enum MyWork {
    InProgress(String),
    UpNext(String),
}

pub fn my_work(context: &Context) -> Option<MyWork> {
    match context {
        Context::Ticket(ticket) => match ticket.category {
            StatusCategory::ToDo => Some(MyWork::UpNext(format!(
                "Assigned ticket: {}",
                ticket.summary
            ))),
            StatusCategory::InProgress => Some(MyWork::InProgress(format!(
                "Assigned ticket: {}",
                ticket.summary
            ))),
            StatusCategory::Done => None,
        },
        Context::PullRequest(pr) if matches!(pr.state, PrState::Draft | PrState::Open) => {
            match pr.role {
                PrRole::Author => Some(MyWork::InProgress(format!(
                    "My open pull request: {}",
                    pr.title
                ))),
                PrRole::Reviewer { requested: true } => Some(MyWork::UpNext(format!(
                    "Review requested on someone else's pull request: {}",
                    pr.title,
                ))),
                PrRole::Reviewer { requested: false } => None,
            }
        }
        _ => None,
    }
}

pub fn awaited_detail(awaited: &Awaited<'_>, now: Timestamp) -> String {
    let Some(context) = awaited.context else {
        return "Waiting on someone else's next move".to_owned();
    };
    match (context, awaited.kind) {
        (Context::PullRequest(pr), AwaitedKind::Review) => {
            format!("My pull request is pending review: {}", pr.title)
        }
        (Context::PullRequest(pr), AwaitedKind::Move)
            if pr.role == (PrRole::Reviewer { requested: false }) =>
        {
            format!(
                "Waiting on the author of a pull request I reviewed: {}",
                pr.title
            )
        }
        (Context::PullRequest(pr), _) => format!("Waiting on a pull request: {}", pr.title),
        (Context::Ticket(ticket), AwaitedKind::Reply) => {
            format!("Waiting for a reply on a ticket: {}", ticket.summary)
        }
        (Context::Ticket(ticket), _) => format!(
            "Someone else has the next step on a ticket with status {}: {}",
            ticket.status, ticket.summary,
        ),
        (Context::Slack(slack), _) => slack
            .messages
            .iter()
            .rev()
            .find(|message| message.at <= now)
            .map_or_else(
                || "Waiting on a Slack conversation".to_owned(),
                |message| format!("Waiting on Slack. Latest message: {}", message.text),
            ),
        (Context::Note(_), _) => "Waiting on someone else's next move".to_owned(),
    }
}

/// A ticket that blocks one of the thread's tickets and is not done
pub fn blocking_detail(link: &TicketLink) -> String {
    let other = &link.other;
    match (other.summary.is_empty(), other.status.is_empty()) {
        (false, false) => format!(
            "Blocked by another ticket with status {}: {}",
            other.status, other.summary
        ),
        (false, true) => format!("Blocked by another ticket: {}", other.summary),
        (true, false) => format!("Blocked by another ticket with status {}", other.status),
        (true, true) => "Blocked by another ticket".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{ChannelKind, ThreadId, ThreadState, TicketKey},
        fixtures::builders,
    };
    use claims::{assert_ok, assert_some};
    use rstest::{fixture, rstest};

    const START: &str = "2026-12-07T08:00:00Z";
    const BEFORE: &str = "2026-12-03T12:00:00Z";
    const DURING: &str = "2026-12-08T12:00:00Z";
    const SETTLED: &str = "2026-12-10T08:00:00Z";

    fn timestamp(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    fn settled(contexts: Vec<Context>, at: &str) -> Vec<String> {
        let at = timestamp(at);
        let thread = builders::thread(
            ThreadId::for_ticket(&assert_some!(TicketKey::parse("APP-8"))),
            "APP-8 Export",
            None,
            contexts.into_iter().map(builders::theirs).collect(),
            ThreadState::Settled { at },
        );
        settled_details(&thread, timestamp(START), at)
    }

    #[fixture]
    fn conversation() -> Context {
        let colleague = builders::person("author", "Author");
        let me = builders::me();
        let messages = vec![
            builders::message(&colleague, "I will check.", timestamp(START)),
            builders::message(
                &colleague,
                "The service is reachable again.",
                timestamp("2026-12-07T10:00:00Z"),
            ),
            builders::message(
                &me,
                "I retried the import successfully.",
                timestamp("2026-12-07T11:00:00Z"),
            ),
        ];
        Context::Slack(builders::slack(
            "support",
            ChannelKind::Channel,
            messages,
            None,
        ))
    }

    fn ticket(category: StatusCategory, updated_at: &str) -> Context {
        let status = if category == StatusCategory::Done {
            "Done"
        } else {
            "In progress"
        };
        builders::ticket(
            &assert_some!(TicketKey::parse("APP-8")),
            "Export",
            (status, category),
            timestamp(updated_at),
        )
    }

    /// A pull request last changed after the work item settled, as a merged
    /// one is when its branch is deleted
    fn merged(at: &str) -> Context {
        let mut pr = builders::pull_request(
            ("app", 42),
            "Export",
            builders::me(),
            timestamp("2026-12-11T09:00:00Z"),
        );
        pr.state = PrState::Merged;
        pr.merged_at = Some(timestamp(at));
        Context::PullRequest(pr)
    }

    fn reviewed(updated_at: &str) -> Context {
        let mut pr = builders::pull_request(
            ("app", 7),
            "Import",
            builders::person("author", "Author"),
            timestamp(updated_at),
        );
        pr.role = PrRole::Reviewer { requested: false };
        Context::PullRequest(pr)
    }

    #[rstest]
    #[case::colleague(
        "2026-12-07T10:30:00Z",
        "Someone else wrote in Slack: The service is reachable again."
    )]
    #[case::own_reply(
        "2026-12-07T11:00:00Z",
        "I wrote in Slack: I retried the import successfully."
    )]
    #[case::nothing_since_the_reporting_start("2026-12-07T09:00:00Z", "Thread marked settled")]
    fn reports_who_supplied_the_latest_relevant_update(
        conversation: Context,
        #[case] settled_at: &str,
        #[case] expected: &str,
    ) {
        assert_eq!(settled(vec![conversation], settled_at), [expected]);
    }

    #[rstest]
    #[case::merged_in_the_window(vec![merged(DURING)], &["My pull request was merged: Export"])]
    #[case::merged_before_the_window(vec![merged(BEFORE)], &[])]
    #[case::ticket_closed_long_after_the_merge(
        vec![merged(BEFORE), ticket(StatusCategory::Done, DURING)],
        &[],
    )]
    #[case::the_merge_reports_the_work_once(
        vec![merged(DURING), ticket(StatusCategory::Done, DURING)],
        &["My pull request was merged: Export"],
    )]
    #[case::ticket_done_in_the_window(
        vec![ticket(StatusCategory::Done, DURING)],
        &["Assigned ticket status is Done: Export"],
    )]
    #[case::ticket_done_before_the_window(vec![ticket(StatusCategory::Done, BEFORE)], &[])]
    #[case::reviewed_in_the_window(
        vec![reviewed(DURING)],
        &["I reviewed someone else's pull request: Import"],
    )]
    #[case::reviewed_before_the_window(vec![reviewed(BEFORE)], &[])]
    #[case::open_ticket_settled_by_hand(
        vec![ticket(StatusCategory::InProgress, BEFORE)],
        &["Thread marked settled"],
    )]
    fn dates_finished_work_by_its_own_time_not_when_the_item_settled(
        #[case] contexts: Vec<Context>,
        #[case] expected: &[&str],
    ) {
        assert_eq!(settled(contexts, SETTLED), expected);
    }

    #[rstest]
    fn talk_about_work_finished_earlier_is_not_new_work(conversation: Context) {
        let contexts = vec![merged(BEFORE), conversation];
        assert_eq!(settled(contexts, SETTLED), Vec::<String>::new());
    }

    #[rstest]
    fn talk_supports_work_finished_in_the_window(conversation: Context) {
        let contexts = vec![merged(DURING), conversation];
        assert_eq!(
            settled(contexts, SETTLED),
            [
                "My pull request was merged: Export",
                "I wrote in Slack: I retried the import successfully.",
            ],
        );
    }
}
