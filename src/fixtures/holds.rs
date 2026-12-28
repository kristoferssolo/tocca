//! The payment holds work: its ticket, stacked pull requests, and the legacy flags cleanup

use crate::{
    domain::{
        Action, ChannelKind, Checks, Context, LinkDirection, Note, NoteId, PrState, PullRequest,
        Relations, ReviewState, Reviewer, StatusCategory, Thread, ThreadContext, ThreadId,
        ThreadState, TicketKey, Turn,
    },
    fixtures::builders::{
        Clock, blocks_link, elza, me, message, mine, pull_request, related, rihards, slack, theirs,
        thread, ticket,
    },
};

pub(super) fn legacy_hold_flags(at: Clock) -> Thread {
    let pr = PullRequest {
        state: PrState::Closed,
        ..pull_request(
            ("ledger-api", 201),
            "Drop legacy hold flags",
            me(),
            at.hours_ago(60),
        )
    };
    thread(
        ThreadId::for_pull_request(&pr.repo, pr.number),
        "Drop legacy hold flags",
        Some("ledger-api"),
        vec![ThreadContext {
            context: Context::PullRequest(pr),
            turn: Turn::Done,
            manual: None,
            ask: None,
            placed: None,
            unread: None,
        }],
        ThreadState::Settled {
            at: at.hours_ago(48),
        },
    )
}

/// The holds ticket: under an epic, with a finished sub-task, blocked by a
/// ticket still in progress, and blocking another.
pub(super) fn holds_ticket(key: &TicketKey, at: Clock) -> Option<Context> {
    let mut context = ticket(
        key,
        "Payment holds API",
        ("In progress", StatusCategory::InProgress),
        at.hours_ago(30),
    );
    if let Context::Ticket(holds) = &mut context {
        holds.relations = Relations {
            parent: related(
                "ORB-2000",
                "Payment holds",
                ("In progress", StatusCategory::InProgress),
            ),
            children: vec![related(
                "ORB-2109",
                "Holds table migration",
                ("Done", StatusCategory::Done),
            )?],
            links: vec![
                blocks_link(
                    "30001",
                    LinkDirection::Inward,
                    related(
                        "ORB-2111",
                        "Ledger lock API",
                        ("In review", StatusCategory::InProgress),
                    )?,
                ),
                blocks_link(
                    "30002",
                    LinkDirection::Outward,
                    related(
                        "ORB-2120",
                        "Show holds in the portal",
                        ("To do", StatusCategory::ToDo),
                    )?,
                ),
            ],
        };
    }
    Some(context)
}

/// Ticket, open PR with unanswered review comments, a Slack question, and an
/// attached note. Offers both actions.
pub(super) fn payment_holds(at: Clock, key: &TicketKey) -> Option<Thread> {
    let id = ThreadId::for_ticket(key);
    let pr = PullRequest {
        unanswered: vec![
            message(
                &rihards(),
                "Should a hold expire on its own after 30 days?",
                at.hours_ago(6),
            ),
            message(
                &rihards(),
                "Can the test cover both EUR and SEK accounts?",
                at.hours_ago(6),
            ),
        ],
        reviewers: vec![
            Reviewer {
                person: rihards(),
                state: ReviewState::Commented,
            },
            Reviewer {
                person: elza(),
                state: ReviewState::Waiting,
            },
        ],
        ticket: Some(key.clone()),
        ..pull_request(
            ("ledger-api", 214),
            "ORB-2108: Add payment holds endpoints",
            me(),
            at.hours_ago(6),
        )
    };
    let actions = vec![
        Action::TransitionTicket {
            key: key.clone(),
            to_status: "In review".to_owned(),
        },
        Action::ShareForReview {
            repo: pr.repo.clone(),
            number: pr.number,
        },
    ];
    let slack = slack(
        "proj-payments",
        ChannelKind::Channel,
        vec![
            message(
                &me(),
                "Holds land with ORB-2108 this week",
                at.hours_ago(50),
            ),
            message(&elza(), "Does a hold also block refunds?", at.hours_ago(48)),
        ],
        Some(key.clone()),
    );
    let note = Note {
        id: NoteId("n-holds-export".to_owned()),
        thread: Some(id.clone()),
        text: "Mikus: finance wants holds visible in the monthly export".to_owned(),
        created_at: at.hours_ago(70),
    };
    Some(Thread {
        actions,
        ..thread(
            id,
            "Payment holds API",
            Some("ledger-api"),
            vec![
                mine(holds_ticket(key, at)?),
                mine(Context::PullRequest(pr)),
                mine(Context::Slack(slack)),
                ThreadContext {
                    context: Context::Note(note),
                    turn: Turn::Done,
                    manual: None,
                    ask: None,
                    placed: None,
                    unread: None,
                },
            ],
            ThreadState::Inbox,
        )
    })
}

/// Two pull requests stacked on each other's branches, offered as one share.
pub(super) fn hold_expiry(at: Clock, key: &TicketKey) -> Thread {
    let job = PullRequest {
        ticket: Some(key.clone()),
        head_branch: "feature/orb-2112-expiry-job".to_owned(),
        base_branch: "main".to_owned(),
        ..pull_request(
            ("ledger-api", 216),
            "ORB-2112: Expire holds after 30 days",
            me(),
            at.hours_ago(9),
        )
    };
    let notice = PullRequest {
        checks: Checks::Failing,
        ticket: Some(key.clone()),
        head_branch: "feature/orb-2112-expiry-notice".to_owned(),
        base_branch: job.head_branch.clone(),
        ..pull_request(
            ("ledger-api", 217),
            "ORB-2112: Notify customers before a hold expires",
            me(),
            at.hours_ago(8),
        )
    };
    Thread {
        actions: vec![Action::ShareStack {
            repo: job.repo.clone(),
            numbers: vec![job.number, notice.number],
        }],
        ..thread(
            ThreadId::for_ticket(key),
            "Hold expiry",
            Some("ledger-api"),
            vec![
                theirs(ticket(
                    key,
                    "Hold expiry",
                    ("In review", StatusCategory::InProgress),
                    at.hours_ago(10),
                )),
                theirs(Context::PullRequest(job)),
                mine(Context::PullRequest(notice)),
            ],
            ThreadState::Inbox,
        )
    }
}
