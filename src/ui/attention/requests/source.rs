//! What one source of a work item asks for.

use crate::{
    domain::{
        ChannelKind, Checks, Context, ContextStatus, JiraNotice, Message, PrRole, PrState,
        PullRequest, ReviewDecision, SlackThread, Thread, ThreadContext, Ticket, Turn,
    },
    mrkdwn,
    ui::{
        attention::requests::{Kind, Line, QUOTED, Request},
        view::{self, ContextIcon},
    },
};
use jiff::Timestamp;
use std::{slice, sync::Arc};

/// A source of a work item, while its requests are read from it.
#[derive(Clone, Copy)]
pub(super) struct Source<'a> {
    pub(super) thread: &'a Arc<Thread>,
    pub(super) index: usize,
    pub(super) entry: &'a ThreadContext,
}

impl<'a> Source<'a> {
    pub(super) fn at(thread: &'a Arc<Thread>, index: usize) -> Option<Self> {
        let entry = thread.contexts.get(index)?;
        Some(Self {
            thread,
            index,
            entry,
        })
    }

    /// What the source asks for itself, while it is the user's move
    pub(super) fn requests(self) -> Vec<Request> {
        let asks = matches!(self.entry.turn, Turn::Mine | Turn::New) || self.entry.ask.is_some();
        if !asks {
            return Vec::new();
        }
        let mut found = match &self.entry.context {
            Context::Ticket(ticket) => self.ticket(ticket),
            Context::PullRequest(pr) => self.pull_request(pr),
            Context::Slack(slack) => vec![self.slack(slack)],
            Context::Note(note) => {
                let mut request = self.step(Kind::Note, "Note".to_owned(), note.created_at);
                request.lines = vec![Line {
                    author: None,
                    text: mrkdwn::plain(&note.text),
                }];
                vec![request]
            }
        };
        // The user put the source on their list though nothing in it asks.
        let explained = found.iter().any(|request| {
            request.kind.group().is_immediate()
                || matches!(request.kind, Kind::Assignment | Kind::Note)
        });
        if !explained && self.entry.manual == Some(ContextStatus::NeedsReply) {
            found.push(self.unprompted_reply());
        }
        found
    }

    fn ticket(self, ticket: &Ticket) -> Vec<Request> {
        let mut found = Vec::new();
        let mentions = after_mine(&ticket.discussion.comments)
            .iter()
            .filter(|comment| comment.mentions_me && !comment.from_me)
            .collect::<Vec<_>>();
        found.extend(self.reply(&mentions, "Jira comment".to_owned()));
        let offered = view::context_action(&self.entry.context, &self.thread.actions).is_some();
        if self.entry.manual.is_some() || offered {
            return found;
        }
        match self.entry.turn {
            Turn::New => {
                let mut request = self.step(
                    Kind::Start,
                    format!("Start {}", ticket.key),
                    ticket.updated_at,
                );
                request.ticket = None;
                found.push(request);
            }
            Turn::Mine => {
                let mut request = self.step(
                    Kind::Continue,
                    format!("Continue {}", ticket.key),
                    ticket.updated_at,
                );
                request.ticket = None;
                request.place = self.thread.asked.map(|_| "Waiting on a reply?".to_owned());
                found.push(request);
            }
            Turn::Theirs | Turn::Done => {}
        }
        found
    }

    fn pull_request(self, pr: &PullRequest) -> Vec<Request> {
        let number = pr.number;
        let comments = pr
            .unanswered
            .iter()
            .filter(|comment| !comment.from_me)
            .collect::<Vec<_>>();
        let place = match comments.len() {
            1 => format!("PR #{number}"),
            count => format!("PR #{number} · {count} comments"),
        };
        let mut found = Vec::new();
        found.extend(self.reply(&comments, place));
        if matches!(pr.state, PrState::Merged | PrState::Closed) {
            return found;
        }
        if pr.role == (PrRole::Reviewer { requested: true }) {
            let at = self.entry.ask.unwrap_or(pr.updated_at);
            found.push(self.step(Kind::Review, format!("Review PR #{number}"), at));
        }
        if pr.role != PrRole::Author {
            return found;
        }
        if pr.review == ReviewDecision::ChangesRequested {
            found.push(self.step(
                Kind::AddressReview,
                format!("Address review on #{number}"),
                pr.reviewed_at.unwrap_or(pr.updated_at),
            ));
        }
        if pr.checks == Checks::Failing {
            found.push(self.step(
                Kind::FixChecks,
                format!("Fix checks on #{number}"),
                pr.updated_at,
            ));
        }
        if pr.state == PrState::Draft {
            found.push(self.step(
                Kind::FinishDraft,
                format!("Finish draft #{number}"),
                pr.updated_at,
            ));
        } else if pr.review == ReviewDecision::Approved && pr.checks != Checks::Failing {
            found.push(self.step(
                Kind::Merge,
                format!("Merge #{number}"),
                pr.reviewed_at.unwrap_or(pr.updated_at),
            ));
        }
        found
    }

    fn slack(self, slack: &SlackThread) -> Request {
        let pending = view::unanswered(slack)
            .iter()
            .filter(|message| matches!(message.notice, None | Some(JiraNotice::Mention)))
            .collect::<Vec<_>>();
        // The list has room for what was asked, not for all that led to it.
        let questions = pending
            .iter()
            .copied()
            .filter(|message| message.text.contains('?'))
            .collect::<Vec<_>>();
        let asked: &[&Message] = if questions.is_empty() {
            pending.last().map_or_default(slice::from_ref)
        } else {
            &questions
        };
        if let Some(mut request) = self.reply(asked, slack_place(slack)) {
            // A later message is as recent as the question it follows.
            if let Some(last) = pending.last() {
                request.at = last.at;
            }
            return request;
        }
        let assignment = view::unanswered(slack)
            .iter()
            .rfind(|message| message.notice == Some(JiraNotice::Assignment));
        assignment.map_or_else(
            || self.unprompted_reply(),
            |message| {
                let mut request =
                    self.step(Kind::Assignment, "Assigned to you".to_owned(), message.at);
                request.place = Some(slack_place(slack));
                request.lines = vec![line(message, false)];
                request
            },
        )
    }

    /// An answer to `comments`, oldest first, gathered in one request
    fn reply(self, comments: &[&Message], place: String) -> Option<Request> {
        let at = comments.iter().map(|comment| comment.at).max()?;
        let mut authors: Vec<&str> = Vec::new();
        for comment in comments {
            if !authors.contains(&comment.author.name.as_str()) {
                authors.push(&comment.author.name);
            }
        }
        let several = authors.len() > 1;
        let mut request = self.step(Kind::Reply, authors.join(", "), at);
        request.place = Some(place);
        request.more = comments.len().saturating_sub(QUOTED);
        request.lines = comments
            .iter()
            .skip(request.more)
            .map(|comment| line(comment, several))
            .collect();
        Some(request)
    }

    /// A reply the user put on their list by hand, where nobody's message
    /// waits for one
    fn unprompted_reply(self) -> Request {
        let context = &self.entry.context;
        let (messages, fallback) = match context {
            Context::Ticket(ticket) => (ticket.discussion.comments.as_slice(), ticket.updated_at),
            Context::PullRequest(pr) => (pr.unanswered.as_slice(), pr.updated_at),
            Context::Slack(slack) => (slack.messages.as_slice(), self.thread.updated_at),
            Context::Note(note) => (Default::default(), note.created_at),
        };
        let last = messages.last();
        let mut request = self.step(
            Kind::Reply,
            format!("Reply in {}", view::place(context)),
            last.map_or(fallback, |message| message.at),
        );
        if let Some(message) = last {
            request.lines = vec![line(message, false)];
        }
        request
    }

    /// A request that shows its work item's title under its own
    pub(super) fn step(self, kind: Kind, title: String, at: Timestamp) -> Request {
        let context = &self.entry.context;
        Request {
            id: format!("{}/{}", kind.slug(), context.key()),
            kind,
            thread: Arc::clone(self.thread),
            context: self.index,
            icon: ContextIcon::for_context(context),
            title,
            place: None,
            ticket: ticket_of(self.thread, context),
            lines: vec![Line {
                author: None,
                text: self.thread.title.clone(),
            }],
            more: 0,
            at,
            unread: self.entry.unread.is_some(),
        }
    }
}

/// The key of the ticket `context` belongs to in `thread`
fn ticket_of(thread: &Thread, context: &Context) -> Option<String> {
    let own = match context {
        Context::Ticket(ticket) => Some(&ticket.key),
        Context::PullRequest(pr) => pr.ticket.as_ref(),
        Context::Slack(slack) => slack.ticket.as_ref(),
        Context::Note(_) => None,
    };
    own.cloned()
        .or_else(|| thread.ticket_key())
        .map(|key| key.to_string())
}

fn slack_place(slack: &SlackThread) -> String {
    match slack.kind {
        ChannelKind::Channel => format!("#{}", slack.channel_name),
        ChannelKind::DirectMessage => "Direct message".to_owned(),
        ChannelKind::Group => slack.channel_name.clone(),
    }
}

/// The messages after the user's last one
fn after_mine(messages: &[Message]) -> &[Message] {
    messages
        .rsplit(|message| message.from_me)
        .next()
        .unwrap_or_default()
}

pub(super) fn line(message: &Message, named: bool) -> Line {
    Line {
        author: named.then(|| message.author.name.clone()),
        text: mrkdwn::plain(&message.text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::ThreadState,
        ui::attention::requests::tests::{
            EXPIRY, HOLDS, fixture, of, summaries, with_pull_request,
        },
    };
    use claims::{assert_none, assert_some};
    use rstest::rstest;

    #[rstest]
    #[case::changes_requested(
        ReviewDecision::ChangesRequested,
        Checks::Failing,
        PrState::Open,
        &["Address review on #217", "Fix checks on #217"]
    )]
    #[case::approved(ReviewDecision::Approved, Checks::Passing, PrState::Open, &["Merge #217"])]
    #[case::approved_but_failing(
        ReviewDecision::Approved,
        Checks::Failing,
        PrState::Open,
        &["Fix checks on #217"]
    )]
    #[case::failing_draft(
        ReviewDecision::Pending,
        Checks::Failing,
        PrState::Draft,
        &["Fix checks on #217", "Finish draft #217"]
    )]
    #[case::merged(ReviewDecision::Approved, Checks::Failing, PrState::Merged, &[])]
    fn own_pull_requests_list_every_step_they_wait_for(
        #[case] review: ReviewDecision,
        #[case] checks: Checks,
        #[case] state: PrState,
        #[case] expected: &[&str],
    ) {
        let mut thread = fixture(EXPIRY);
        thread.actions.clear();
        with_pull_request(&mut thread, |pr| {
            pr.review = review;
            pr.checks = checks;
            pr.state = state;
        });
        let mut found = summaries(&of([thread]));
        found.sort_unstable();
        let mut expected = expected.to_vec();
        expected.sort_unstable();
        assert_eq!(found, expected);
    }

    #[test]
    fn a_long_conversation_shows_its_latest_comments() {
        let mut thread = fixture(HOLDS);
        with_pull_request(&mut thread, |pr| {
            pr.unanswered = pr
                .unanswered
                .iter()
                .cycle()
                .take(5)
                .enumerate()
                .map(|(index, comment)| Message {
                    text: format!("Comment {index}"),
                    ..comment.clone()
                })
                .collect();
        });
        let found = of([thread]);
        let reply = assert_some!(
            found
                .iter()
                .find(|request| request.id.starts_with("reply/pr"))
        );
        assert_eq!(reply.more, 2);
        assert_eq!(
            reply
                .lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            ["Comment 2", "Comment 3", "Comment 4"]
        );
    }

    #[test]
    fn slack_shows_the_question_rather_than_what_followed_it() {
        let found = of([fixture("Can you check the EE VAT rounding case?")]);
        let reply = assert_some!(found.first());
        assert_eq!(reply.summary(), "Reply to Anete · Direct message");
        assert_eq!(
            reply
                .lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            ["Can you check the EE VAT rounding case?"]
        );
        assert_none!(reply.ticket.as_ref());
    }

    #[test]
    fn a_source_put_on_the_list_by_hand_asks_for_a_reply() {
        let mut thread = fixture("Template locale fallback");
        thread.state = ThreadState::Inbox;
        for entry in &mut thread.contexts {
            entry.manual = Some(ContextStatus::NeedsReply);
            entry.turn = Turn::Mine;
        }
        let found = of([thread]);
        let reply = assert_some!(found.first());
        assert_eq!(found.len(), 1);
        assert_eq!(reply.kind, Kind::Reply);
        assert!(reply.title.starts_with("Reply in notify-service#85"));
    }
}
