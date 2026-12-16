//! What needs the user, one entry per reply, review, or fix instead of one
//! per work item, so a ticket waiting on a status change cannot hide the
//! question asked beside it.
//!
//! Each request comes from one source of a work item and follows the turn and
//! status the engine gave that source. A status set by hand therefore clears
//! what its source asks and leaves the item's other sources alone. One-click
//! fixes stay until they are applied, as the engine keeps offering them.

mod source;

use crate::{
    domain::{Action, Context, Thread, ThreadContext, ThreadState},
    ui::{
        attention::requests::source::{Source, line},
        view::{self, ContextIcon},
    },
};
use jiff::Timestamp;
use std::{collections::HashMap, slice, sync::Arc};

/// The comments a conversation shows in the list at most
const QUOTED: usize = 3;

/// How soon a request wants the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    /// Someone waits for an answer
    Respond,
    /// Someone or something waits for a step other than an answer
    Act,
    /// The user's own work, which nobody waits on
    Continue,
}

impl Group {
    pub const ALL: [Self; 3] = [Self::Respond, Self::Act, Self::Continue];

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Respond => "Respond",
            Self::Act => "Act",
            Self::Continue => "Continue",
        }
    }

    /// Whether it counts toward what needs the user now
    #[must_use]
    pub const fn is_immediate(self) -> bool {
        !matches!(self, Self::Continue)
    }
}

/// What a request asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Reply,
    /// Review someone else's pull request
    Review,
    /// Work in the changes a review asked for
    AddressReview,
    FixChecks,
    Merge,
    /// A one-click fix
    Fix(Action),
    /// The reminder of a wait set by hand is due
    FollowUp,
    /// Take up a ticket that is still to do
    Start,
    /// Go on with a ticket in progress
    Continue,
    FinishDraft,
    /// A ticket assigned to the user, known only from Jira's message
    Assignment,
    Note,
}

impl Kind {
    #[must_use]
    pub const fn group(&self) -> Group {
        match self {
            Self::Reply => Group::Respond,
            Self::Review
            | Self::AddressReview
            | Self::FixChecks
            | Self::Merge
            | Self::Fix(_)
            | Self::FollowUp => Group::Act,
            Self::Start | Self::Continue | Self::FinishDraft | Self::Assignment | Self::Note => {
                Group::Continue
            }
        }
    }

    /// For [`Request::id`]
    const fn slug(&self) -> &'static str {
        match self {
            Self::Reply => "reply",
            Self::Review => "review",
            Self::AddressReview => "address-review",
            Self::FixChecks => "fix-checks",
            Self::Merge => "merge",
            Self::Fix(_) => "fix",
            Self::FollowUp => "follow-up",
            Self::Start => "start",
            Self::Continue => "continue",
            Self::FinishDraft => "finish-draft",
            Self::Assignment => "assignment",
            Self::Note => "note",
        }
    }

    /// Whether marking its source done clears the request. A one-click fix
    /// and a due reminder outlast that, and a note takes no status.
    #[must_use]
    pub const fn ends_with_source(&self) -> bool {
        !matches!(self, Self::Fix(_) | Self::FollowUp | Self::Note)
    }
}

/// One line of a request: what someone wrote, or the work item's title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// Who wrote it, when the request gathers several people
    pub author: Option<String>,
    pub text: String,
}

/// One thing that needs the user, from one source of a work item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// Names the source and the kind, so it survives syncs and moving the
    /// source to another work item
    pub id: String,
    pub kind: Kind,
    pub thread: Arc<Thread>,
    /// The source's place in [`Thread::contexts`]
    pub context: usize,
    pub icon: ContextIcon,
    /// Who waits for an answer, or the step to take
    pub title: String,
    /// Where it comes from, when `title` does not say
    pub place: Option<String>,
    /// The ticket it belongs to, when `title` does not say
    pub ticket: Option<String>,
    pub lines: Vec<Line>,
    /// Comments left out of `lines`
    pub more: usize,
    pub at: Timestamp,
    pub unread: bool,
}

impl Request {
    /// The source it comes from
    #[must_use]
    pub fn source(&self) -> Option<&ThreadContext> {
        self.thread.contexts.get(self.context)
    }

    /// What it asks for, where its source is not shown beside it
    #[must_use]
    pub fn summary(&self) -> String {
        match (&self.kind, &self.place) {
            (Kind::Reply, Some(place)) => format!("Reply to {} · {place}", self.title),
            (_, Some(place)) => format!("{} · {place}", self.title),
            (_, None) => self.title.clone(),
        }
    }
}

/// Everything in `threads` that needs the user: replies, then other steps,
/// then their own work, newest first in each.
///
/// Work items in Waiting, Snoozed, or Settled ask nothing. A stack of pull
/// requests is shared once, even when its members sit in several items.
#[must_use]
pub fn requests(threads: &[Arc<Thread>]) -> Vec<Request> {
    let mut found: Vec<Request> = Vec::new();
    let mut stacks: HashMap<Action, usize> = HashMap::new();
    let open = threads
        .iter()
        .filter(|thread| matches!(thread.state, ThreadState::Inbox | ThreadState::Todo));
    for request in open.flat_map(of_thread) {
        let Kind::Fix(action @ Action::ShareStack { .. }) = &request.kind else {
            found.push(request);
            continue;
        };
        match stacks.get(action).and_then(|&index| found.get_mut(index)) {
            // The same item keeps it whichever one synced last
            Some(kept) if request.id < kept.id => *kept = request,
            Some(_) => {}
            None => {
                stacks.insert(action.clone(), found.len());
                found.push(request);
            }
        }
    }
    found.sort_by(|a, b| {
        let groups = a.kind.group().cmp(&b.kind.group());
        groups
            .then_with(|| b.at.cmp(&a.at))
            .then_with(|| a.id.cmp(&b.id))
    });
    found
}

/// How many of `requests` need the user now, leaving out their own work
#[must_use]
pub fn immediate(requests: &[Request]) -> usize {
    requests
        .iter()
        .filter(|request| request.kind.group().is_immediate())
        .count()
}

fn of_thread(thread: &Arc<Thread>) -> Vec<Request> {
    let mut found = thread
        .contexts
        .iter()
        .enumerate()
        .flat_map(|(index, entry)| {
            let source = Source {
                thread,
                index,
                entry,
            };
            source.requests()
        })
        .collect::<Vec<_>>();
    found.extend(follow_up(thread));
    found.extend(thread.actions.iter().filter_map(|action| {
        let index = thread.contexts.iter().position(|entry| {
            view::context_action(&entry.context, slice::from_ref(action)).is_some()
        })?;
        fix(thread, index, action)
    }));
    // Jira's message about a ticket adds nothing beside the ticket itself.
    let has_ticket = found
        .iter()
        .any(|request| request.icon == ContextIcon::Ticket);
    if has_ticket {
        found.retain(|request| request.kind != Kind::Assignment);
    }
    found
}

fn fix(thread: &Arc<Thread>, index: usize, action: &Action) -> Option<Request> {
    let source = Source::at(thread, index)?;
    let (place, at) = match (&source.entry.context, action) {
        (Context::PullRequest(pr), Action::ShareStack { numbers, .. }) => {
            let numbers = numbers
                .iter()
                .map(|number| format!("#{number}"))
                .collect::<Vec<_>>()
                .join(", ");
            (Some(numbers), pr.updated_at)
        }
        (Context::PullRequest(pr), _) => (Some(format!("PR #{}", pr.number)), pr.updated_at),
        (Context::Ticket(ticket), _) => (None, ticket.updated_at),
        _ => (None, thread.updated_at),
    };
    let mut request = source.step(Kind::Fix(action.clone()), view::action_label(action), at);
    request.place = place;
    Some(request)
}

/// The reminder of a wait set by hand, once it is due
fn follow_up(thread: &Arc<Thread>) -> Option<Request> {
    let waiting = thread.waiting?;
    let question = thread
        .contexts
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| Some((index, entry.context.open_question()?)))
        .max_by_key(|(_, message)| message.at);
    let source = Source::at(thread, question.map_or(0, |(index, _)| index))?;
    let at = waiting.remind_at.unwrap_or(waiting.at);
    let mut request = source.step(Kind::FollowUp, "Follow up".to_owned(), at);
    request.id = format!("follow-up/{}", thread.id);
    request.place = Some("No reply yet".to_owned());
    if let Some((_, message)) = question {
        request.lines = vec![line(message, false)];
    }
    Some(request)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::{
        domain::{ContextStatus, PullRequest, ThreadId, Turn, Waiting},
        ui::tests::fixture_threads,
    };
    use claims::{assert_some, assert_some_eq};
    use rstest::rstest;

    pub const HOLDS: &str = "Payment holds API";
    pub const EXPIRY: &str = "Hold expiry";

    pub fn fixture(title: &str) -> Thread {
        let found = fixture_threads()
            .into_iter()
            .find(|thread| thread.title == title);
        assert_some!(found)
    }

    pub fn of(threads: impl IntoIterator<Item = Thread>) -> Vec<Request> {
        requests(&threads.into_iter().map(Arc::new).collect::<Vec<_>>())
    }

    pub fn summaries(requests: &[Request]) -> Vec<String> {
        requests.iter().map(Request::summary).collect()
    }

    fn source_mut(thread: &mut Thread, wanted: fn(&Context) -> bool) -> &mut ThreadContext {
        let found = thread
            .contexts
            .iter_mut()
            .find(|entry| wanted(&entry.context));
        assert_some!(found)
    }

    const fn is_slack(context: &Context) -> bool {
        matches!(context, Context::Slack(_))
    }

    const fn is_pull_request(context: &Context) -> bool {
        matches!(context, Context::PullRequest(_))
    }

    /// As the engine leaves a source the user marked done
    const fn mark_done(entry: &mut ThreadContext) {
        entry.manual = Some(ContextStatus::Done);
        entry.turn = Turn::Done;
        entry.ask = None;
    }

    pub fn with_pull_request(thread: &mut Thread, change: impl Fn(&mut PullRequest)) {
        for entry in &mut thread.contexts {
            if let Context::PullRequest(pr) = &mut entry.context {
                change(pr);
            }
        }
    }

    #[test]
    fn a_ticket_in_progress_shows_each_question_and_step_at_once() {
        let found = of([fixture(HOLDS)]);

        assert_eq!(
            summaries(&found),
            [
                "Reply to Rihards · PR #214 · 2 comments",
                "Reply to Elza · #proj-payments",
                "Share for review · PR #214",
                "Move to In review",
            ]
        );
        assert_eq!(immediate(&found), 4);
        assert!(
            found
                .iter()
                .all(|request| request.ticket.as_deref() == Some("ORB-2108"))
        );
        let comments = assert_some!(found.first());
        assert_eq!(
            comments
                .lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            [
                "Should a hold expire on its own after 30 days?",
                "Can the test cover both EUR and SEK accounts?",
            ]
        );
    }

    #[test]
    fn finishing_one_source_leaves_the_rest_of_the_ticket() {
        let mut thread = fixture(HOLDS);
        mark_done(source_mut(&mut thread, is_slack));
        assert_eq!(
            summaries(&of([thread.clone()])),
            [
                "Reply to Rihards · PR #214 · 2 comments",
                "Share for review · PR #214",
                "Move to In review",
            ]
        );

        mark_done(source_mut(&mut thread, is_pull_request));
        assert_eq!(
            summaries(&of([thread])),
            ["Share for review · PR #214", "Move to In review"],
            "a one-click fix outlasts Done on its source"
        );
    }

    #[test]
    fn an_applied_fix_hands_the_ticket_over_to_ongoing_work() {
        let mut thread = fixture(HOLDS);
        thread.actions.clear();
        let found = of([thread]);
        let last = assert_some!(found.last());
        assert_eq!(last.summary(), "Continue ORB-2108");
        assert_eq!(last.kind.group(), Group::Continue);
        assert_eq!(immediate(&found), 2, "the questions still count");
    }

    #[test]
    fn reading_changes_the_unread_mark_only() {
        let mut thread = fixture(HOLDS);
        for entry in &mut thread.contexts {
            entry.unread = Some(Timestamp::UNIX_EPOCH);
        }
        let unread = of([thread.clone()]);
        assert!(unread.iter().all(|request| request.unread));

        for entry in &mut thread.contexts {
            entry.unread = None;
        }
        let read = of([thread]);
        assert!(read.iter().all(|request| !request.unread));
        assert_eq!(summaries(&read), summaries(&unread));
    }

    #[rstest]
    #[case::waiting(ThreadState::Waiting)]
    #[case::snoozed(ThreadState::Snoozed { until: Timestamp::MAX })]
    #[case::settled(ThreadState::Settled { at: Timestamp::UNIX_EPOCH })]
    fn set_aside_work_asks_nothing(#[case] state: ThreadState) {
        let thread = Thread {
            state,
            ..fixture(HOLDS)
        };
        assert_eq!(of([thread]), []);
    }

    #[test]
    fn a_due_reminder_asks_for_a_follow_up_on_the_open_question() {
        let thread = Thread {
            state: ThreadState::Inbox,
            ..fixture("VAT rounding on credit notes")
        };
        let waiting = assert_some!(thread.waiting);

        let found = of([thread]);

        assert_eq!(
            summaries(&found),
            ["Follow up · No reply yet", "Finish draft #214"]
        );
        let follow_up = assert_some!(found.first());
        assert_some_eq!(waiting.remind_at, follow_up.at);
        assert!(matches!(
            assert_some!(follow_up.source()).context,
            Context::Slack(_)
        ));
        assert!(!follow_up.kind.ends_with_source());
        assert_eq!(immediate(&found), 1);
    }

    #[test]
    fn a_wait_without_a_question_still_follows_up() {
        let thread = Thread {
            waiting: Some(Waiting {
                at: Timestamp::UNIX_EPOCH,
                remind_at: None,
            }),
            ..fixture("Retry failed webhook deliveries")
        };
        assert_eq!(
            summaries(&of([thread])),
            ["Review PR #88", "Follow up · No reply yet"]
        );
    }

    #[test]
    fn a_stack_is_shared_once_beside_its_failing_checks() {
        assert_eq!(
            summaries(&of([fixture(EXPIRY)])),
            ["Fix checks on #217", "Share stack (2) · #216, #217"]
        );

        let other = Thread {
            id: ThreadId::from_stored("ticket:ORB-9999".to_owned()),
            ..fixture(EXPIRY)
        };
        let shares = of([fixture(EXPIRY), other])
            .into_iter()
            .filter(|request| matches!(request.kind, Kind::Fix(_)))
            .count();
        assert_eq!(shares, 1);
    }
}
