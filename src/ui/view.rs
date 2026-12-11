//! What the sidebar and the thread panel show for a thread, kept apart from
//! the components so it can be tested without rendering.

use std::cmp::Reverse;
use std::mem::{Discriminant, discriminant};

use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::domain::{
    Action, ChannelKind, Checks, Context, Message, PrRole, PrState, PullRequest, ReviewDecision,
    SlackThread, Thread, ThreadContext, ThreadState, Turn,
};
use crate::ui::time;

/// The kinds of context a sidebar row shows one icon for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextIcon {
    Ticket,
    PullRequest,
    Review,
    Merged,
    Slack,
    Note,
}

impl ContextIcon {
    #[must_use]
    pub const fn for_context(context: &Context) -> Self {
        match context {
            Context::Ticket(_) => Self::Ticket,
            Context::PullRequest(pr) => match (pr.state, pr.role) {
                (PrState::Merged, _) => Self::Merged,
                (_, PrRole::Reviewer { .. }) => Self::Review,
                (_, PrRole::Author) => Self::PullRequest,
            },
            Context::Slack(_) => Self::Slack,
            Context::Note(_) => Self::Note,
        }
    }
}

/// One icon on the third line of a sidebar row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowIcon {
    pub icon: ContextIcon,
    /// Some context of this kind is the user's move.
    pub mine: bool,
    pub label: String,
}

/// One icon per kind of context, in thread order. Several pull requests share
/// one icon, which is lit when any of them is the user's move.
#[must_use]
pub fn row_icons(thread: &Thread) -> Vec<RowIcon> {
    let mut icons: Vec<(Discriminant<Context>, RowIcon)> = Vec::new();
    for ThreadContext { context, turn } in &thread.contexts {
        let mine = *turn == Turn::Mine;
        let kind = discriminant(context);
        match icons.iter_mut().find(|(seen, _)| *seen == kind) {
            Some((_, icon)) if mine && !icon.mine => *icon = row_icon(context, mine),
            Some(_) => {}
            None => icons.push((kind, row_icon(context, mine))),
        }
    }
    icons.into_iter().map(|(_, icon)| icon).collect()
}

fn row_icon(context: &Context, mine: bool) -> RowIcon {
    RowIcon {
        icon: ContextIcon::for_context(context),
        mine,
        label: status(context),
    }
}

/// What sits next to the key on the third sidebar line: a ticket key, else a
/// pull request number and its author, else the person a Slack thread waits on.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Subject {
    pub key: Option<String>,
    pub person: Option<String>,
}

#[must_use]
pub fn subject(thread: &Thread) -> Subject {
    let contexts = || thread.contexts.iter().map(|context| &context.context);
    let ticket_key = contexts().find_map(|context| match context {
        Context::Ticket(ticket) => Some(ticket.key.to_string()),
        Context::PullRequest(PullRequest { ticket, .. })
        | Context::Slack(SlackThread { ticket, .. }) => ticket.as_ref().map(ToString::to_string),
        Context::Note(_) => None,
    });
    if ticket_key.is_some() {
        return Subject {
            key: ticket_key,
            person: None,
        };
    }
    contexts()
        .find_map(|context| match context {
            Context::PullRequest(pr) => Some(Subject {
                key: Some(format!("#{}", pr.number)),
                person: matches!(pr.role, PrRole::Reviewer { .. }).then(|| pr.author.name.clone()),
            }),
            Context::Slack(slack) => Some(Subject {
                key: None,
                person: slack
                    .messages
                    .iter()
                    .rev()
                    .find(|message| !message.from_me)
                    .map(|message| message.author.name.clone()),
            }),
            Context::Ticket(_) | Context::Note(_) => None,
        })
        .unwrap_or_default()
}

/// The muted status beside a context's name.
#[must_use]
pub fn status(context: &Context) -> String {
    match context {
        Context::Ticket(ticket) => ticket.status.clone(),
        Context::PullRequest(pr) => pull_request_status(pr),
        Context::Slack(slack) => match slack.kind {
            ChannelKind::DirectMessage => "Direct message".to_owned(),
            ChannelKind::Group => "Group".to_owned(),
            ChannelKind::Channel => match unanswered(slack).len() {
                0 => "Answered".to_owned(),
                1 => "1 unanswered".to_owned(),
                count => format!("{count} unanswered"),
            },
        },
        Context::Note(_) => "Note".to_owned(),
    }
}

fn pull_request_status(pr: &PullRequest) -> String {
    let state = match pr.state {
        PrState::Draft => "Draft",
        PrState::Open => "Open",
        PrState::Merged => return "Merged".to_owned(),
        PrState::Closed => return "Closed".to_owned(),
    };
    let detail = match (pr.role, pr.review, pr.checks) {
        (PrRole::Reviewer { requested: true }, _, _) => "review requested",
        (_, ReviewDecision::ChangesRequested, _) => "changes requested",
        (_, _, Checks::Failing) => "checks failing",
        (_, ReviewDecision::Approved, _) => "approved",
        (_, _, Checks::Pending) => "checks running",
        (_, _, Checks::Passing) => "checks passed",
        (_, _, Checks::None) => return state.to_owned(),
    };
    format!("{state}, {detail}")
}

/// Messages after the user's last reply in a Slack thread.
#[must_use]
pub fn unanswered(slack: &SlackThread) -> &[Message] {
    let start = slack
        .messages
        .iter()
        .rposition(|message| message.from_me)
        .map_or(0, |mine| mine.saturating_add(1));
    slack.messages.get(start..).unwrap_or_default()
}

/// Threads sorted into the sidebar's sections.
#[derive(Debug, Default)]
pub struct Groups {
    /// Most recently updated first.
    pub inbox: Vec<Thread>,
    /// Most recently updated first.
    pub waiting: Vec<Thread>,
    /// Soonest to wake first.
    pub snoozed: Vec<Thread>,
    /// Most recently settled first.
    pub settled: Vec<Thread>,
}

impl Groups {
    #[must_use]
    pub fn of(threads: &[Thread]) -> Self {
        let mut groups = Self::default();
        for thread in threads {
            let group = match thread.state {
                ThreadState::Inbox => &mut groups.inbox,
                ThreadState::Waiting => &mut groups.waiting,
                ThreadState::Snoozed { .. } => &mut groups.snoozed,
                ThreadState::Settled { .. } => &mut groups.settled,
            };
            group.push(thread.clone());
        }
        groups
            .inbox
            .sort_by_key(|thread| Reverse(thread.updated_at));
        groups
            .waiting
            .sort_by_key(|thread| Reverse(thread.updated_at));
        groups.snoozed.sort_by_key(|thread| mark_time(thread.state));
        groups
            .settled
            .sort_by_key(|thread| Reverse(mark_time(thread.state)));
        groups
    }
}

const fn mark_time(state: ThreadState) -> Option<Timestamp> {
    match state {
        ThreadState::Snoozed { until: at } | ThreadState::Settled { at } => Some(at),
        ThreadState::Inbox | ThreadState::Waiting => None,
    }
}

/// The label of the one-click fix offered for `context`, if any.
#[must_use]
pub fn action_label(context: &Context, actions: &[Action]) -> Option<String> {
    actions.iter().find_map(|action| match (action, context) {
        (Action::TransitionTicket { key, to_status }, Context::Ticket(ticket))
            if *key == ticket.key =>
        {
            Some(format!("Move to {to_status}"))
        }
        (Action::ShareForReview { repo, number }, Context::PullRequest(pr))
            if *repo == pr.repo && *number == pr.number =>
        {
            Some("Share for review".to_owned())
        }
        _ => None,
    })
}

/// What the right edge of a collapsed-group row shows.
#[must_use]
pub fn group_label(thread: &Thread, now: Timestamp, zone: &TimeZone) -> String {
    match thread.state {
        ThreadState::Inbox | ThreadState::Waiting => time::age(thread.updated_at, now),
        ThreadState::Snoozed { until } => time::day(until, now, zone, true),
        ThreadState::Settled { at } => time::day(at, now, zone, false),
    }
}

/// The state a thread returns to when the user clears its mark.
#[must_use]
pub fn unmarked_state(thread: &Thread) -> ThreadState {
    let mine = thread
        .contexts
        .iter()
        .any(|context| context.turn == Turn::Mine);
    if mine {
        ThreadState::Inbox
    } else {
        ThreadState::Waiting
    }
}

#[cfg(test)]
mod tests {
    use claims::{assert_ok, assert_some};

    use super::*;
    use crate::fixtures;

    fn ts(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    fn fixture(title: &str) -> Thread {
        let threads = assert_some!(fixtures::threads(ts("2026-12-10T12:00:00Z")));
        assert_some!(threads.into_iter().find(|thread| thread.title == title))
    }

    #[test]
    fn slack_messages_after_the_last_reply_are_unanswered() {
        let thread = fixture("Which migration goes first on Friday?");
        let Some(Context::Slack(slack)) = thread.contexts.first().map(|c| &c.context) else {
            panic!("expected a Slack context");
        };
        assert_eq!(unanswered(slack), []);

        let thread = fixture("Can you check the EE VAT rounding case?");
        let Some(Context::Slack(slack)) = thread.contexts.first().map(|c| &c.context) else {
            panic!("expected a Slack context");
        };
        assert_eq!(unanswered(slack).len(), 2);
    }

    #[test]
    fn ticket_threads_show_the_key_and_review_threads_the_author() {
        assert_eq!(
            subject(&fixture("Payment holds API")),
            Subject {
                key: Some("ORB-2108".to_owned()),
                person: None
            }
        );
        assert_eq!(
            subject(&fixture("Retry failed webhook deliveries")),
            Subject {
                key: Some("#88".to_owned()),
                person: Some("Edgars".to_owned())
            }
        );
        assert_eq!(
            subject(&fixture("Should the welcome email wait until KYC passes?")).person,
            Some("Dace".to_owned())
        );
    }

    #[test]
    fn row_icons_light_only_the_users_moves() {
        let icons = row_icons(&fixture("Invoice PDF footer"));
        let lit: Vec<(ContextIcon, bool)> =
            icons.iter().map(|icon| (icon.icon, icon.mine)).collect();
        assert_eq!(
            lit,
            [(ContextIcon::Ticket, true), (ContextIcon::Merged, false)]
        );
    }

    #[test]
    fn clearing_a_mark_returns_to_the_derived_state() {
        assert_eq!(
            unmarked_state(&fixture("Normalize stored phone numbers")),
            ThreadState::Inbox
        );
        assert_eq!(
            unmarked_state(&fixture("Bulk export endpoint")),
            ThreadState::Waiting
        );
    }

    #[test]
    fn groups_sort_each_section() {
        let threads = assert_some!(fixtures::threads(ts("2026-12-10T12:00:00Z")));
        let groups = Groups::of(&threads);
        let titles = |group: &[Thread]| -> Vec<String> {
            group.iter().map(|thread| thread.title.clone()).collect()
        };
        assert_eq!(
            titles(&groups.snoozed),
            [
                "Dace, QA environment data",
                "Normalize stored phone numbers"
            ]
        );
        assert_eq!(
            titles(&groups.settled),
            [
                "Drop legacy hold flags",
                "Statement period dates",
                "What is the daily refund limit now?"
            ]
        );
        let ages: Vec<Timestamp> = groups
            .inbox
            .iter()
            .map(|thread| thread.updated_at)
            .collect();
        assert!(ages.is_sorted_by(|newer, older| newer >= older), "{ages:?}");
    }

    #[test]
    fn actions_attach_to_the_matching_context() {
        let thread = fixture("Payment holds API");
        let labels: Vec<Option<String>> = thread
            .contexts
            .iter()
            .map(|context| action_label(&context.context, &thread.actions))
            .collect();
        assert_eq!(
            labels,
            [
                Some("Move to In review".to_owned()),
                Some("Share for review".to_owned()),
                None,
                None
            ]
        );
        let other = fixture("Invoice PDF footer");
        let foreign = assert_some!(other.contexts.first());
        assert_eq!(action_label(&foreign.context, &thread.actions), None);
    }
}
