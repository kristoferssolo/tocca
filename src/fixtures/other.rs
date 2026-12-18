//! Fixture threads outside the holds and billing work: reviews, an export, a phone cleanup, and a note

use crate::{
    domain::{
        Checks, Context, Note, NoteId, PrRole, PrState, PullRequest, ReviewDecision,
        StatusCategory, Thread, ThreadId, ThreadState, TicketKey,
    },
    fixtures::builders::{Clock, ORG, edgars, me, mine, pull_request, theirs, thread, ticket},
};

pub(super) fn phone_normalization(at: Clock, key: &TicketKey) -> Thread {
    thread(
        ThreadId::for_ticket(key),
        "Normalize stored phone numbers",
        Some("ledger-api"),
        vec![mine(ticket(
            key,
            "Normalize stored phone numbers",
            ("To do", StatusCategory::ToDo),
            at.hours_ago(200),
        ))],
        ThreadState::Snoozed {
            until: at.hours_ahead(70),
        },
    )
}

pub(super) fn webhook_review(at: Clock) -> Thread {
    thread(
        ThreadId::for_pull_request(&format!("{ORG}/notify-service"), 88),
        "Retry failed webhook deliveries",
        Some("notify-service"),
        vec![mine(Context::PullRequest(PullRequest {
            checks: Checks::Pending,
            ..pull_request(
                ("notify-service", 88),
                "Retry failed webhook deliveries",
                edgars(),
                at.hours_ago(25),
            )
        }))],
        ThreadState::Inbox,
    )
}

pub(super) fn bulk_export(at: Clock, key: &TicketKey) -> Thread {
    thread(
        ThreadId::for_ticket(key),
        "Bulk export endpoint",
        Some("ledger-api"),
        vec![
            theirs(ticket(
                key,
                "Bulk export endpoint",
                ("In review", StatusCategory::InProgress),
                at.hours_ago(100),
            )),
            theirs(Context::PullRequest(PullRequest {
                state: PrState::Draft,
                checks: Checks::Failing,
                ticket: Some(key.clone()),
                ..pull_request(
                    ("ledger-api", 209),
                    "ORB-2071: Stream bulk exports",
                    me(),
                    at.hours_ago(96),
                )
            })),
        ],
        ThreadState::Waiting,
    )
}

/// A review the user already gave, waiting on the author.
pub(super) fn locale_fallback_review(at: Clock) -> Thread {
    thread(
        ThreadId::for_pull_request(&format!("{ORG}/notify-service"), 85),
        "Template locale fallback",
        Some("notify-service"),
        vec![theirs(Context::PullRequest(PullRequest {
            role: PrRole::Reviewer { requested: false },
            checks: Checks::None,
            review: ReviewDecision::ChangesRequested,
            ..pull_request(
                ("notify-service", 85),
                "Template locale fallback",
                edgars(),
                at.hours_ago(28),
            )
        }))],
        ThreadState::Waiting,
    )
}

/// A note that is a thread of its own.
pub(super) fn qa_environment_note(at: Clock) -> Thread {
    let note = Note {
        id: NoteId("n-qa-environment".to_owned()),
        thread: None,
        text: "Ask Dace when the QA environment gets fresh data".to_owned(),
        created_at: at.hours_ago(20),
    };
    thread(
        ThreadId::for_note(&note.id),
        "Dace, QA environment data",
        None,
        vec![mine(Context::Note(note))],
        ThreadState::Snoozed {
            until: at.hours_ahead(18),
        },
    )
}
