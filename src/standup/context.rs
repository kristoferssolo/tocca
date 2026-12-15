use crate::domain::{Awaited, AwaitedKind, Context, PrRole, PrState, StatusCategory, TicketLink};
use jiff::Timestamp;

pub fn settled_detail(context: &Context, start: Timestamp, end: Timestamp) -> Option<String> {
    match context {
        Context::Ticket(ticket)
            if ticket.category == StatusCategory::Done && ticket.updated_at <= end =>
        {
            Some(format!(
                "Assigned ticket status is {}: {}",
                ticket.status, ticket.summary,
            ))
        }
        Context::PullRequest(pr) if pr.updated_at <= end => match (pr.role, pr.state) {
            (PrRole::Author, PrState::Merged) => {
                Some(format!("My pull request was merged: {}", pr.title))
            }
            (PrRole::Author, PrState::Closed) => {
                Some(format!("My pull request was closed: {}", pr.title))
            }
            (PrRole::Reviewer { requested: false }, _) => Some(format!(
                "I reviewed someone else's pull request: {}",
                pr.title
            )),
            _ => None,
        },
        Context::Slack(slack) => {
            let message = slack
                .messages
                .iter()
                .rev()
                .find(|message| start < message.at && message.at <= end)?;
            let speaker = if message.from_me { "I" } else { "Someone else" };
            Some(format!("{speaker} wrote in Slack: {}", message.text))
        }
        _ => None,
    }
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
    use crate::{domain::ChannelKind, fixtures::builders};
    use claims::{assert_none, assert_ok, assert_some_eq};
    use rstest::{fixture, rstest};

    fn timestamp(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    #[fixture]
    fn conversation() -> Context {
        let colleague = builders::person("author", "Author");
        let me = builders::me();
        let messages = vec![
            builders::message(
                &colleague,
                "I will check.",
                timestamp("2026-12-07T08:00:00Z"),
            ),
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

    #[rstest]
    #[case::colleague(
        "2026-12-07T10:30:00Z",
        "Someone else wrote in Slack: The service is reachable again."
    )]
    #[case::own_reply(
        "2026-12-07T11:00:00Z",
        "I wrote in Slack: I retried the import successfully."
    )]
    fn reports_who_supplied_the_latest_relevant_update(
        conversation: Context,
        #[case] settled_at: &str,
        #[case] expected: &str,
    ) {
        assert_some_eq!(
            settled_detail(
                &conversation,
                timestamp("2026-12-07T08:00:00Z"),
                timestamp(settled_at),
            )
            .as_deref(),
            expected,
        );
    }

    #[rstest]
    fn ignores_slack_activity_on_or_before_the_reporting_start(conversation: Context) {
        assert_none!(settled_detail(
            &conversation,
            timestamp("2026-12-07T08:00:00Z"),
            timestamp("2026-12-07T09:00:00Z"),
        ));
    }
}
