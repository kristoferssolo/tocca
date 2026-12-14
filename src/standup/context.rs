use crate::domain::{Context, PrRole, PrState, ReviewDecision, StatusCategory};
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

pub fn waiting_detail(context: &Context, now: Timestamp) -> String {
    match context {
        Context::Ticket(ticket) => format!("Waiting on my assigned ticket: {}", ticket.summary),
        Context::PullRequest(pr)
            if pr.role == PrRole::Author
                && pr.state == PrState::Open
                && pr.review == ReviewDecision::Pending =>
        {
            format!("My pull request is pending review: {}", pr.title)
        }
        Context::PullRequest(pr) => format!("Waiting on a pull request: {}", pr.title),
        Context::Slack(slack) => slack
            .messages
            .iter()
            .rev()
            .find(|message| message.at <= now)
            .map_or_else(
                || "Waiting on a Slack conversation".to_owned(),
                |message| format!("Waiting on Slack. Latest message: {}", message.text),
            ),
        Context::Note(_) => "Waiting on someone else's next move".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{ChannelKind, Message, Person, SlackThread};
    use claims::{assert_none, assert_ok, assert_some_eq};
    use rstest::{fixture, rstest};

    fn timestamp(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    #[fixture]
    fn conversation() -> Context {
        let messages = [
            ("2026-12-07T08:00:00Z", false, "I will check."),
            (
                "2026-12-07T10:00:00Z",
                false,
                "The service is reachable again.",
            ),
            (
                "2026-12-07T11:00:00Z",
                true,
                "I retried the import successfully.",
            ),
        ];
        Context::Slack(SlackThread {
            skipped: 0,
            channel_id: "channel".to_owned(),
            channel_name: "support".to_owned(),
            kind: ChannelKind::Channel,
            thread_ts: "thread".to_owned(),
            permalink: "https://slack.example.test/link".to_owned(),
            messages: messages
                .into_iter()
                .map(|(at, from_me, text)| Message {
                    author: Person {
                        id: "author".to_owned(),
                        name: "Author".to_owned(),
                    },
                    from_me,
                    text: text.to_owned(),
                    at: timestamp(at),
                    url: None,
                    mentions_me: false,
                })
                .collect(),
            ticket: None,
        })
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
