use crate::domain::{
    Awaited, AwaitedKind, Context, ReviewerChange, ThreadContext, ThreadId, TicketKey, Turn,
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// A one-click fix the app offers for a thread.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Action {
    /// Move a ticket whose status fell behind its pull request.
    TransitionTicket { key: TicketKey, to_status: String },
    /// Post a pull request to the review channel.
    ShareForReview { repo: String, number: u64 },
    /// Post a stack of pull requests to the review channel in one message,
    /// listed bottom first in the order to review them.
    ShareStack { repo: String, numbers: Vec<u64> },
    /// Mark the user's draft pull requests ready for review, listed bottom
    /// first when they form a stack. `share` also posts them to the review
    /// channel in one message; it is false once one is already there.
    MarkReady {
        repo: String,
        numbers: Vec<u64>,
        share: bool,
        /// Who to ask for a review of each. The engine offers no change; the
        /// user's choice fills it in.
        #[serde(default, skip_serializing_if = "ReviewerChange::is_empty")]
        reviewers: ReviewerChange,
    },
    /// Change who is asked to review the user's open pull request. Built from
    /// the user's choice, never offered by the engine.
    ChangeReviewers {
        repo: String,
        number: u64,
        change: ReviewerChange,
    },
}

/// A state the user set by hand. It outranks the derived state until it
/// expires or the thread changes.
///
/// [`Mark::Settled`] keeps existing Slack channel conversations quiet
/// until someone directly mentions the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Mark {
    Snoozed { until: Timestamp },
    Settled { at: Timestamp },
}

/// A work item the user put in Waiting by hand, keyed by [`ThreadId`].
///
/// It holds whatever the item's contexts say, until someone else writes or
/// reviews there after `at`, something not in `baseline` asks the user, or
/// the item finishes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wait {
    pub at: Timestamp,
    /// When to bring the item back to My work if the wait still holds.
    /// `None` waits without a deadline.
    pub remind_at: Option<Timestamp>,
    /// What already asked the user when the wait was set, as
    /// [`crate::engine::wait_signals`] lists it
    pub baseline: Vec<String>,
}

/// A [`Wait`] that still holds, as a [`Thread`] carries it
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Waiting {
    pub at: Timestamp,
    pub remind_at: Option<Timestamp>,
}

/// Where a thread shows up in the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ThreadState {
    /// At least one context is the user's move.
    Inbox,
    /// Nothing is in motion, but an ask the user has not taken up waits.
    Todo,
    /// Every open context waits on someone else, or the user put the thread
    /// in Waiting by hand and its reminder is not due.
    Waiting,
    Snoozed {
        until: Timestamp,
    },
    Settled {
        at: Timestamp,
    },
}

/// Everything about one piece of work, ready for the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: ThreadId,
    pub title: String,
    /// Repository or channel shown above the title, such as `api`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub contexts: Vec<ThreadContext>,
    pub state: ThreadState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<Action>,
    /// Actions the sync service applies on its own. They are not offered to
    /// the user and do not make the thread the user's move.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automatic: Vec<Action>,
    /// What finishes the user's drafts. Only the user knows when a draft is
    /// finished, so unlike `actions` these never ask for anything: they do
    /// not change the thread's state, end a wait, or count as a next step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ready: Vec<Action>,
    /// The wait the user set by hand, while it holds. The thread is
    /// [`ThreadState::Waiting`] until its reminder is due, then
    /// [`ThreadState::Inbox`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<Waiting>,
    /// When the user asked a question nobody has answered yet, while
    /// nothing but the item's own ongoing work keeps it in the inbox. The UI
    /// suggests Waiting for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<Timestamp>,
    pub updated_at: Timestamp,
}

impl Thread {
    /// The ticket the work item is named after, or else its first ticket
    #[must_use]
    pub fn ticket_key(&self) -> Option<TicketKey> {
        self.id
            .as_str()
            .strip_prefix("ticket:")
            .and_then(TicketKey::parse)
            .or_else(|| {
                self.contexts.iter().find_map(|entry| match &entry.context {
                    Context::Ticket(ticket) => Some(ticket.key.clone()),
                    _ => None,
                })
            })
    }

    /// Everything the thread waits on someone else for: reviews of the user's
    /// pull requests, conversations and items the user put in Waiting, and a
    /// question nobody has answered. When none of those explains why the
    /// thread is in Waiting, it is each context that is someone else's move,
    /// or else the thread as a whole, so a thread in Waiting always waits for
    /// something.
    ///
    /// A pull request the user has yet to share for review is their own move,
    /// and a settled thread waits for nothing.
    #[must_use]
    pub fn awaited(&self) -> Vec<Awaited<'_>> {
        if matches!(self.state, ThreadState::Settled { .. }) {
            return Vec::new();
        }
        let mut found = self
            .contexts
            .iter()
            .filter(|entry| !self.offers_share(&entry.context))
            .filter_map(|entry| {
                Some(Awaited {
                    kind: entry.awaits()?,
                    context: Some(&entry.context),
                })
            })
            .collect::<Vec<_>>();
        if self.waiting.is_some() || self.asked.is_some() {
            let context = self
                .contexts
                .iter()
                .filter_map(|entry| Some((entry.context.open_question()?.at, &entry.context)))
                .max_by_key(|(at, _)| *at)
                .map(|(_, context)| context);
            let listed = found.iter().any(|awaited| match context {
                Some(_) => awaited.context == context,
                None => awaited.kind == AwaitedKind::Reply,
            });
            if !listed {
                found.push(Awaited {
                    kind: AwaitedKind::Reply,
                    context,
                });
            }
        }
        if found.is_empty() && self.state == ThreadState::Waiting {
            found.extend(
                self.contexts
                    .iter()
                    .filter(|entry| entry.turn == Turn::Theirs)
                    .map(|entry| Awaited {
                        kind: AwaitedKind::Move,
                        context: Some(&entry.context),
                    }),
            );
            if found.is_empty() {
                found.push(Awaited {
                    kind: AwaitedKind::Move,
                    context: None,
                });
            }
        }
        found
    }

    /// Whether an action offers to share `context` for review.
    #[must_use]
    pub fn offers_share(&self, context: &Context) -> bool {
        let Context::PullRequest(pr) = context else {
            return false;
        };
        self.actions.iter().any(|action| match action {
            Action::ShareForReview { repo, number } => *repo == pr.repo && *number == pr.number,
            Action::ShareStack { repo, numbers } => {
                *repo == pr.repo && numbers.contains(&pr.number)
            }
            Action::TransitionTicket { .. }
            | Action::MarkReady { .. }
            | Action::ChangeReviewers { .. } => false,
        })
    }
}
