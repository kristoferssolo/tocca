//! What a work item asks of the user next, and what Start does for it.

use crate::{
    domain::{
        Checks, Context, Message, PrRole, PrState, PullRequest, ReviewDecision, Thread,
        ThreadContext, ThreadState, Turn,
    },
    ui::{
        snooze::presets,
        time,
        view::{
            context::{action_label, channel_label, context_status},
            reading::unanswered,
        },
    },
};
use jiff::{Timestamp, tz::TimeZone};

/// The latest message that mentions the user and that the user has not
/// answered since, among `messages`.
fn unanswered_mention(messages: &[Message]) -> Option<&Message> {
    let start = messages
        .iter()
        .rposition(|message| message.from_me)
        .map_or(0, |mine| mine.saturating_add(1));
    messages
        .get(start..)
        .unwrap_or_default()
        .iter()
        .rev()
        .find(|message| message.mentions_me && !message.from_me)
}

/// When `thread` last asked something of the user: its latest
/// [`ThreadContext::ask`], else its latest update.
#[must_use]
pub(super) fn asked_at(thread: &Thread) -> Timestamp {
    thread
        .contexts
        .iter()
        .filter_map(|context: &ThreadContext| context.ask)
        .max()
        .unwrap_or(thread.updated_at)
}

/// Whether `thread` waits for the user to take up an ask. Snoozed and
/// settled threads do not.
#[must_use]
pub(super) fn asks(thread: &Thread) -> bool {
    matches!(
        thread.state,
        ThreadState::Inbox | ThreadState::Todo | ThreadState::Waiting
    ) && (thread.state == ThreadState::Todo
        || thread.contexts.iter().any(|context| context.ask.is_some()))
}

/// What Start does for a thread that [`asks`], so its button can say so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartKind {
    /// Moves a to-do ticket to in progress in Jira, and the item to My work
    /// unless it is there already
    Ticket { in_my_work: bool },
    /// Takes up a new ask of an item already in My work
    TakeUp,
    /// Moves the item to My work
    Move,
}

impl StartKind {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ticket { .. } | Self::Move => "Start",
            Self::TakeUp => "Take up",
        }
    }

    #[must_use]
    pub const fn pending_label(self) -> &'static str {
        match self {
            Self::Ticket { .. } | Self::Move => "Starting…",
            Self::TakeUp => "Taking up…",
        }
    }

    #[must_use]
    pub const fn retry_label(self) -> &'static str {
        match self {
            Self::Ticket { .. } | Self::Move => "Retry start",
            Self::TakeUp => "Retry take up",
        }
    }

    #[must_use]
    pub const fn tip(self) -> &'static str {
        match self {
            Self::Ticket { in_my_work: false } => {
                "Move to My work. A linked to-do ticket moves to In progress in Jira."
            }
            Self::Ticket { in_my_work: true } => {
                "Take up the new ask. A linked to-do ticket moves to In progress in Jira."
            }
            Self::TakeUp => "Take up the new ask and mark it as needing your reply.",
            Self::Move => "Move to My work.",
        }
    }

    /// What a failure message follows, such as `Could not start`.
    #[must_use]
    pub const fn failure(self) -> &'static str {
        match self {
            Self::Ticket { .. } | Self::Move => "Could not start",
            Self::TakeUp => "Could not take up",
        }
    }
}

/// What Start would do for `thread`, or `None` when it asks nothing.
#[must_use]
pub fn start_kind(thread: &Thread) -> Option<StartKind> {
    if !asks(thread) {
        return None;
    }
    let moves_ticket = thread.contexts.iter().any(
        |context| matches!(&context.context, Context::Ticket(ticket) if ticket.moves_on_start()),
    );
    let in_my_work = thread.state == ThreadState::Inbox;
    if moves_ticket {
        return Some(StartKind::Ticket { in_my_work });
    }
    if in_my_work {
        return Some(StartKind::TakeUp);
    }
    Some(StartKind::Move)
}

/// What a work item's row says is next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextStep {
    pub text: String,
    /// The step is the user's, so it stands out.
    pub mine: bool,
}

/// The user's next step on `thread`: its one-click fix, else what its most
/// pressing context asks of them. Other threads say what they wait for or
/// until when they are snoozed. A thread waiting by hand says when its
/// reminder is due, or once due, since when nobody replied; one with an
/// unanswered question asks whether it waits on a reply.
#[must_use]
pub fn next_step(thread: &Thread, now: Timestamp, zone: &TimeZone) -> Option<NextStep> {
    let muted = |text: String| Some(NextStep { text, mine: false });
    if let Some(waiting) = thread.waiting {
        let since = time::day(waiting.at, now, zone, false);
        return match (thread.state, waiting.remind_at) {
            (ThreadState::Inbox, _) => Some(NextStep {
                text: format!("No reply since {since}"),
                mine: true,
            }),
            (_, Some(remind_at)) => {
                muted(format!("Remind {}", time::day(remind_at, now, zone, true)))
            }
            (_, None) => muted(format!("Waiting since {since}")),
        };
    }
    if thread.asked.is_some() && thread.state == ThreadState::Inbox {
        return muted("Waiting on a reply?".to_owned());
    }
    match thread.state {
        ThreadState::Snoozed { until } if presets::is_indefinite(until) => {
            return muted("Until woken".to_owned());
        }
        ThreadState::Snoozed { until } => {
            return muted(format!("Until {}", time::day(until, now, zone, true)));
        }
        ThreadState::Settled { at } => {
            return muted(format!("Settled {}", time::day(at, now, zone, false)));
        }
        ThreadState::Inbox | ThreadState::Todo | ThreadState::Waiting => {}
    }
    if let Some(action) = thread.actions.first() {
        return Some(NextStep {
            text: action_label(action),
            mine: true,
        });
    }
    let with_turn = |turn: Turn| thread.contexts.iter().find(|context| context.turn == turn);
    if let Some(context) = with_turn(Turn::Mine).or_else(|| with_turn(Turn::New)) {
        return Some(NextStep {
            text: step(&context.context, context.turn),
            mine: true,
        });
    }
    with_turn(Turn::Theirs).and_then(|context| muted(context_status(context)))
}

fn step(context: &Context, turn: Turn) -> String {
    match context {
        Context::Ticket(ticket) if turn == Turn::New => format!("Start {}", ticket.key),
        Context::Ticket(ticket)
            if let Some(mention) = unanswered_mention(&ticket.discussion.comments) =>
        {
            format!("Reply to {}", mention.author.name)
        }
        Context::Ticket(ticket) => format!("Continue {}", ticket.key),
        Context::PullRequest(pr) => pull_request_step(pr),
        Context::Slack(slack) => unanswered(slack).last().map_or_else(
            || format!("Reply in {}", channel_label(slack)),
            |message| format!("Reply to {}", message.author.name),
        ),
        Context::Note(_) => "Note".to_owned(),
    }
}

fn pull_request_step(pr: &PullRequest) -> String {
    let number = pr.number;
    if matches!(pr.role, PrRole::Reviewer { .. }) {
        return format!("Review #{number}");
    }
    let replying_to = pr.unanswered.iter().rev().find(|message| !message.from_me);
    match (pr.review, pr.checks, replying_to, pr.state) {
        (ReviewDecision::ChangesRequested, ..) => format!("Address review on #{number}"),
        (_, Checks::Failing, ..) => format!("Fix checks on #{number}"),
        (_, _, Some(message), _) => format!("Reply to {}", message.author.name),
        (_, _, _, PrState::Draft) => format!("Finish draft #{number}"),
        (ReviewDecision::Approved, ..) => format!("Merge #{number}"),
        _ => format!("Follow up on #{number}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{StatusCategory, Waiting},
        ui::view::tests::{fixture, ts, with_ask},
    };
    use claims::assert_some;
    use rstest::rstest;

    #[rstest]
    #[case::to_do_ticket(
        ThreadState::Todo,
        StatusCategory::ToDo,
        false,
        Some(StartKind::Ticket { in_my_work: false })
    )]
    #[case::to_do_ticket_in_my_work(
        ThreadState::Inbox,
        StatusCategory::ToDo,
        false,
        Some(StartKind::Ticket { in_my_work: true })
    )]
    #[case::started_ticket_in_my_work(
        ThreadState::Inbox,
        StatusCategory::InProgress,
        false,
        Some(StartKind::TakeUp)
    )]
    #[case::someone_elses_to_do_ticket(
        ThreadState::Inbox,
        StatusCategory::ToDo,
        true,
        Some(StartKind::TakeUp)
    )]
    #[case::todo_without_a_to_do_ticket(
        ThreadState::Todo,
        StatusCategory::InProgress,
        false,
        Some(StartKind::Move)
    )]
    #[case::settled(
        ThreadState::Settled { at: ts("2026-12-10T11:30:00Z") },
        StatusCategory::ToDo,
        false,
        None
    )]
    fn start_says_what_it_will_do(
        #[case] state: ThreadState,
        #[case] category: StatusCategory,
        #[case] not_mine: bool,
        #[case] expected: Option<StartKind>,
    ) {
        let mut thread = with_ask(fixture("Payment holds API"), ts("2026-12-10T11:00:00Z"));
        thread.state = state;
        let Some(Context::Ticket(ticket)) = thread
            .contexts
            .first_mut()
            .map(|context| &mut context.context)
        else {
            panic!("expected a ticket context");
        };
        ticket.category = category;
        ticket.not_mine = not_mine;
        assert_eq!(start_kind(&thread), expected);
    }

    #[rstest]
    #[case::one_click_fix("Payment holds API", Some(("Move to In review", true)))]
    #[case::review("Retry failed webhook deliveries", Some(("Review #88", true)))]
    #[case::unanswered_slack("Can you check the EE VAT rounding case?", Some(("Reply to Anete", true)))]
    #[case::waiting("Bulk export endpoint", Some(("In review", false)))]
    #[case::unanswered_question("Analyse refund total drift", Some(("Waiting on a reply?", false)))]
    fn next_steps_name_the_users_move_or_what_is_awaited(
        #[case] title: &str,
        #[case] expected: Option<(&str, bool)>,
    ) {
        let step = next_step(&fixture(title), ts("2026-12-10T12:00:00Z"), &TimeZone::UTC);
        assert_eq!(
            step.as_ref().map(|step| (step.text.as_str(), step.mine)),
            expected
        );
    }

    #[rstest]
    #[case::timed(ts("2026-12-11T09:00:00Z"), "Until Fri 09:00")]
    #[case::indefinite(presets::INDEFINITE_UNTIL, "Until woken")]
    fn snoozed_items_say_until_when(#[case] until: Timestamp, #[case] expected: &str) {
        let mut thread = fixture("Dace, QA environment data");
        thread.state = ThreadState::Snoozed { until };
        let step = assert_some!(next_step(
            &thread,
            ts("2026-12-10T12:00:00Z"),
            &TimeZone::UTC
        ));
        assert_eq!((step.text.as_str(), step.mine), (expected, false));
    }

    #[rstest]
    #[case::reminder_set(
        ThreadState::Waiting,
        Some("2026-12-11T09:00:00Z"),
        "Remind Fri 09:00",
        false
    )]
    #[case::no_deadline(ThreadState::Waiting, None, "Waiting since Thu", false)]
    #[case::reminder_due(
        ThreadState::Inbox,
        Some("2026-12-10T11:00:00Z"),
        "No reply since Thu",
        true
    )]
    fn items_waiting_by_hand_say_when_they_come_back(
        #[case] state: ThreadState,
        #[case] remind_at: Option<&str>,
        #[case] expected: &str,
        #[case] mine: bool,
    ) {
        let mut thread = fixture("Dace, QA environment data");
        thread.state = state;
        thread.waiting = Some(Waiting {
            at: ts("2026-12-10T09:00:00Z"),
            remind_at: remind_at.map(ts),
        });
        let step = assert_some!(next_step(
            &thread,
            ts("2026-12-10T12:00:00Z"),
            &TimeZone::UTC
        ));
        assert_eq!(step.text, expected);
        assert_eq!(step.mine, mine);
    }
}
