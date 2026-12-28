//! Invoicing and statement work: a merged fix, a hand-set wait, an analysis, and a date bug

use crate::{
    domain::{
        Action, ChannelKind, Context, PrState, PullRequest, ReviewDecision, ReviewerChange,
        StatusCategory, Thread, ThreadContext, ThreadId, ThreadState, TicketKey, Turn, Waiting,
    },
    fixtures::builders::{
        Clock, ORG, dace, me, message, mine, pull_request, slack, thread, ticket,
    },
};

pub(super) fn statement_dates(at: Clock, key: &TicketKey) -> Thread {
    thread(
        ThreadId::for_ticket(key),
        "Statement period dates",
        Some("portal-web"),
        vec![ThreadContext {
            context: ticket(
                key,
                "Statement period dates",
                ("Done", StatusCategory::Done),
                at.hours_ago(80),
            ),
            turn: Turn::Done,
            manual: None,
            ask: None,
            placed: None,
            unread: None,
        }],
        ThreadState::Settled {
            at: at.hours_ago(72),
        },
    )
}

/// The pull request merged but the ticket still says "In review".
pub(super) fn invoice_footer(at: Clock, key: &TicketKey) -> Thread {
    Thread {
        actions: vec![Action::TransitionTicket {
            key: key.clone(),
            to_status: "Done".to_owned(),
        }],
        ..thread(
            ThreadId::for_ticket(key),
            "Invoice PDF footer",
            Some("portal-web"),
            vec![
                mine(ticket(
                    key,
                    "Invoice PDF footer",
                    ("In review", StatusCategory::InProgress),
                    at.hours_ago(40),
                )),
                ThreadContext {
                    context: Context::PullRequest(PullRequest {
                        state: PrState::Merged,
                        review: ReviewDecision::Approved,
                        ticket: Some(key.clone()),
                        ..pull_request(
                            ("portal-web", 431),
                            "ORB-2093: Show company details in the invoice footer",
                            me(),
                            at.hours_ago(3),
                        )
                    }),
                    turn: Turn::Done,
                    manual: None,
                    ask: None,
                    placed: None,
                    unread: None,
                },
            ],
            ThreadState::Inbox,
        )
    }
}

/// A draft pull request the user put in Waiting by hand until a colleague
/// answers, with a reminder tomorrow.
pub(super) fn vat_rounding(at: Clock, key: &TicketKey) -> Thread {
    Thread {
        waiting: Some(Waiting {
            at: at.hours_ago(2),
            remind_at: Some(at.hours_ahead(20)),
        }),
        ready: vec![Action::MarkReady {
            repo: format!("{ORG}/ledger-api"),
            numbers: vec![214],
            share: true,
            reviewers: ReviewerChange::default(),
        }],
        ..thread(
            ThreadId::for_ticket(key),
            "VAT rounding on credit notes",
            Some("ledger-api"),
            vec![
                mine(Context::PullRequest(PullRequest {
                    state: PrState::Draft,
                    ticket: Some(key.clone()),
                    ..pull_request(
                        ("ledger-api", 214),
                        "ORB-2120: Round VAT per credit note line",
                        me(),
                        at.hours_ago(3),
                    )
                })),
                ThreadContext {
                    context: Context::Slack(slack(
                        "proj-invoicing",
                        ChannelKind::Channel,
                        vec![message(
                            &me(),
                            "@Elza should credit notes round VAT per line or per total?",
                            at.hours_ago(2),
                        )],
                        Some(key.clone()),
                    )),
                    turn: Turn::Done,
                    manual: None,
                    ask: None,
                    placed: None,
                    unread: None,
                },
            ],
            ThreadState::Waiting,
        )
    }
}

/// An analysis in progress whose next step is a colleague's export, which
/// the user asked for; tocca suggests Waiting.
pub(super) fn refund_drift(at: Clock, key: &TicketKey) -> Thread {
    Thread {
        asked: Some(at.mins_ago(50)),
        ..thread(
            ThreadId::for_ticket(key),
            "Analyse refund total drift",
            None,
            vec![
                mine(ticket(
                    key,
                    "Analyse refund total drift",
                    ("In Progress", StatusCategory::InProgress),
                    at.hours_ago(6),
                )),
                ThreadContext {
                    context: Context::Slack(slack(
                        "Dace",
                        ChannelKind::DirectMessage,
                        vec![
                            message(
                                &dace(),
                                "Refund totals drifted again in March",
                                at.hours_ago(5),
                            ),
                            message(
                                &me(),
                                "Could you export the March refunds ledger for ORB-2125?",
                                at.mins_ago(50),
                            ),
                        ],
                        Some(key.clone()),
                    )),
                    turn: Turn::Done,
                    manual: None,
                    ask: None,
                    placed: None,
                    unread: None,
                },
            ],
            ThreadState::Inbox,
        )
    }
}
