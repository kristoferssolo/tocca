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
        for action in &thread.actions {
            seen.insert(match action {
                Action::TransitionTicket { .. } => "transition",
                Action::ShareForReview { .. } => "share",
                Action::ShareStack { .. } => "share stack",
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
        for action in &thread.actions {
            let found = thread
                .contexts
                .iter()
                .any(|context| match (action, &context.context) {
                    (Action::TransitionTicket { key, .. }, Context::Ticket(ticket)) => {
                        &ticket.key == key
                    }
                    (Action::ShareForReview { repo, number }, Context::PullRequest(pr)) => {
                        &pr.repo == repo && pr.number == *number
                    }
                    (Action::ShareStack { repo, numbers }, Context::PullRequest(pr)) => {
                        &pr.repo == repo && numbers.contains(&pr.number)
                    }
                    _ => false,
                });
            assert!(found, "{action:?} in {}", thread.id);
        }
    }
}
