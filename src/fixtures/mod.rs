//! Invented threads that stand in for the engine until it is wired up.
//!
//! The people, the `brightmoor` GitHub organization, and the `ORB` ticket keys
//! are made up. Together the threads cover every [`Context`] variant, every
//! [`ThreadState`], every [`Action`] variant, and both [`PrRole`]s, so each UI
//! path has something to render, along with a wait set by hand and a question
//! that suggests one.
//!
//! [`ThreadState`]: crate::domain::ThreadState
//! [`Action`]: crate::domain::Action
//! [`PrRole`]: crate::domain::PrRole

mod billing;
#[cfg(not(test))]
mod builders;
#[cfg(test)]
pub(crate) mod builders;
mod conversations;
mod holds;
mod other;

use crate::{
    domain::{Context, ReviewerOptions, Thread, TicketKey, Turn},
    fixtures::{
        billing::{invoice_footer, refund_drift, statement_dates, vat_rounding},
        builders::{Clock, anete, dace, elza, me, person, rihards},
        conversations::conversations,
        holds::{hold_expiry, legacy_hold_flags, payment_holds},
        other::{
            bulk_export, locale_fallback_review, phone_normalization, qa_environment_note,
            webhook_review,
        },
    },
};
use jiff::Timestamp;

/// The fixture user's name, as fixture messages mention them
#[must_use]
pub fn my_name() -> String {
    me().name
}

/// Who the fixture user can ask for a review
#[must_use]
pub fn reviewer_options() -> ReviewerOptions {
    ReviewerOptions {
        usual: vec![anete(), elza(), rihards()],
        others: vec![dace(), person("marta", "Marta")],
    }
}

/// Builds the fixture threads with ages relative to `now`, or `None` when a
/// ticket key literal in this file is malformed.
#[must_use]
pub fn threads(now: Timestamp) -> Option<Vec<Thread>> {
    let at = Clock(now);
    let holds = TicketKey::parse("ORB-2108")?;
    let footer = TicketKey::parse("ORB-2093")?;
    let export = TicketKey::parse("ORB-2071")?;
    let phones = TicketKey::parse("ORB-2050")?;
    let statements = TicketKey::parse("ORB-1987")?;
    let expiry = TicketKey::parse("ORB-2112")?;
    let rounding = TicketKey::parse("ORB-2120")?;
    let drift = TicketKey::parse("ORB-2125")?;
    let mut threads = vec![
        payment_holds(at, &holds)?,
        hold_expiry(at, &expiry),
        webhook_review(at),
        invoice_footer(at, &footer),
        bulk_export(at, &export),
        locale_fallback_review(at),
        phone_normalization(at, &phones),
        qa_environment_note(at),
        legacy_hold_flags(at),
        statement_dates(at, &statements),
        vat_rounding(at, &rounding),
        refund_drift(at, &drift),
    ];
    threads.extend(conversations(at));
    for context in threads.iter_mut().flat_map(|thread| &mut thread.contexts) {
        context.ask = (context.turn == Turn::New).then(|| ask_at(&context.context, now));
    }
    Some(threads)
}

/// When a new fixture ask arrived: its latest message, or else its update
fn ask_at(context: &Context, now: Timestamp) -> Timestamp {
    match context {
        Context::Ticket(ticket) => ticket.updated_at,
        Context::PullRequest(pr) => pr.updated_at,
        Context::Slack(slack) => slack.messages.last().map_or(now, |message| message.at),
        Context::Note(note) => note.created_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Action, PrRole, ThreadState};
    use claims::assert_some;
    use std::collections::HashSet;

    fn fixtures() -> Vec<Thread> {
        assert_some!(threads(Timestamp::UNIX_EPOCH))
    }

    #[test]
    fn thread_ids_are_unique() {
        let fixtures = fixtures();
        let ids = fixtures
            .iter()
            .map(|thread| &thread.id)
            .collect::<HashSet<_>>();
        assert_eq!(ids.len(), fixtures.len());
    }

    /// The matches are exhaustive, so a new variant stops this from compiling
    /// until a fixture covers it.
    #[test]
    fn every_variant_is_covered() {
        let mut seen = HashSet::new();
        for thread in fixtures() {
            seen.insert(match thread.state {
                ThreadState::Inbox => "inbox",
                ThreadState::Todo => "todo",
                ThreadState::Waiting => "waiting",
                ThreadState::Snoozed { .. } => "snoozed",
                ThreadState::Settled { .. } => "settled",
            });
            for action in thread.actions.iter().chain(&thread.ready) {
                seen.insert(match action {
                    Action::TransitionTicket { .. } => "transition",
                    Action::ShareForReview { .. } => "share",
                    Action::ShareStack { .. } => "share stack",
                    Action::MarkReady { .. } => "mark ready",
                    Action::ChangeReviewers { .. } => "change reviewers",
                });
            }
            for context in &thread.contexts {
                seen.insert(match &context.context {
                    Context::Ticket(_) => "ticket",
                    Context::PullRequest(pr) => match pr.role {
                        PrRole::Author => "author",
                        PrRole::Reviewer { .. } => "reviewer",
                    },
                    Context::Slack(_) => "slack",
                    Context::Note(_) => "note",
                });
            }
        }
        let expected = HashSet::from([
            "inbox",
            "todo",
            "waiting",
            "snoozed",
            "settled",
            "transition",
            "share",
            "share stack",
            "mark ready",
            "ticket",
            "author",
            "reviewer",
            "slack",
            "note",
        ]);
        assert_eq!(seen, expected);
    }

    /// Mirrors the rule in [`ThreadState`]: the inbox holds threads with at
    /// least one context that is the user's move, to do holds threads whose
    /// open asks are new, and waiting holds the rest and waits set by hand.
    #[test]
    fn derived_states_match_the_turns() {
        for thread in fixtures() {
            let has = |turn| thread.contexts.iter().any(|context| context.turn == turn);
            let (mine, new) = (has(Turn::Mine), has(Turn::New));
            match thread.state {
                ThreadState::Inbox => assert!(mine, "{}", thread.id),
                ThreadState::Todo => assert!(!mine && new, "{}", thread.id),
                ThreadState::Waiting => {
                    assert!(thread.waiting.is_some() || !mine && !new, "{}", thread.id);
                }
                ThreadState::Snoozed { .. } | ThreadState::Settled { .. } => {}
            }
        }
    }

    #[test]
    fn actions_point_at_contexts_in_their_thread() {
        for thread in fixtures() {
            for action in thread.actions.iter().chain(&thread.ready) {
                let found =
                    thread
                        .contexts
                        .iter()
                        .any(|context| match (action, &context.context) {
                            (Action::TransitionTicket { key, .. }, Context::Ticket(ticket)) => {
                                &ticket.key == key
                            }
                            (Action::ShareForReview { repo, number }, Context::PullRequest(pr)) => {
                                &pr.repo == repo && pr.number == *number
                            }
                            (
                                Action::ShareStack { repo, numbers }
                                | Action::MarkReady { repo, numbers, .. },
                                Context::PullRequest(pr),
                            ) => &pr.repo == repo && numbers.contains(&pr.number),
                            _ => false,
                        });
                assert!(found, "{action:?} in {}", thread.id);
            }
        }
    }
}
