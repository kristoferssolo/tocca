//! Invented threads that stand in for the engine until it is wired up.
//!
//! The people, the `brightmoor` GitHub organization, and the `ORB` ticket keys
//! are made up. Together the threads cover every [`Context`] variant, every
//! [`ThreadState`], every [`Action`] variant, and both [`PrRole`]s, so each UI
//! path has something to render, along with a wait set by hand and a question
//! that suggests one.

#[cfg(not(test))]
mod builders;
#[cfg(test)]
pub(crate) mod builders;

use crate::{
    domain::{
        Action, ChannelKind, Checks, Context, LinkDirection, Note, NoteId, PrRole, PrState,
        PullRequest, Relations, ReviewDecision, StatusCategory, Thread, ThreadContext, ThreadId,
        ThreadState, TicketKey, Turn, Waiting,
    },
    fixtures::builders::{
        Clock, ORG, anete, blocks_link, dace, edgars, elza, me, message, mine, pull_request,
        related, rihards, slack, slack_thread, theirs, thread, ticket,
    },
};
use jiff::Timestamp;

/// The fixture user's name, as fixture messages mention them
#[must_use]
pub fn my_name() -> String {
    me().name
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

/// Slack threads that mention no ticket: a channel question, a DM, a group
/// waiting on others, and a settled one.
fn conversations(at: Clock) -> [Thread; 4] {
    [
        slack_thread(
            "proj-onboarding",
            ChannelKind::Channel,
            vec![message(
                &dace(),
                "@Me should the welcome email wait until KYC passes?",
                at.hours_ago(26),
            )],
            Turn::New,
            ThreadState::Todo,
        ),
        slack_thread(
            "Anete",
            ChannelKind::DirectMessage,
            vec![
                message(
                    &anete(),
                    "Can you check the EE VAT rounding case?",
                    at.hours_ago(5),
                ),
                message(&anete(), "Invoice 4471 is the odd one", at.mins_ago(290)),
            ],
            Turn::Mine,
            ThreadState::Inbox,
        ),
        slack_thread(
            "Rihards, Elza",
            ChannelKind::Group,
            vec![
                message(
                    &rihards(),
                    "Which migration goes first on Friday?",
                    at.hours_ago(4),
                ),
                message(
                    &me(),
                    "Ledger first, then notify. Elza, ok?",
                    at.hours_ago(3),
                ),
            ],
            Turn::Theirs,
            ThreadState::Waiting,
        ),
        slack_thread(
            "proj-payments",
            ChannelKind::Channel,
            vec![
                message(
                    &elza(),
                    "What is the daily refund limit now?",
                    at.hours_ago(98),
                ),
                message(
                    &me(),
                    "5000 EUR, set in the ledger config",
                    at.hours_ago(97),
                ),
            ],
            Turn::Done,
            ThreadState::Settled {
                at: at.hours_ago(96),
            },
        ),
    ]
}

fn phone_normalization(at: Clock, key: &TicketKey) -> Thread {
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

fn legacy_hold_flags(at: Clock) -> Thread {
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

fn statement_dates(at: Clock, key: &TicketKey) -> Thread {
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

/// The holds ticket: under an epic, with a finished sub-task, blocked by a
/// ticket still in progress, and blocking another.
fn holds_ticket(key: &TicketKey, at: Clock) -> Option<Context> {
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
fn payment_holds(at: Clock, key: &TicketKey) -> Option<Thread> {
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
fn hold_expiry(at: Clock, key: &TicketKey) -> Thread {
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

fn webhook_review(at: Clock) -> Thread {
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

/// The pull request merged but the ticket still says "In review".
fn invoice_footer(at: Clock, key: &TicketKey) -> Thread {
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
fn vat_rounding(at: Clock, key: &TicketKey) -> Thread {
    Thread {
        waiting: Some(Waiting {
            at: at.hours_ago(2),
            remind_at: Some(at.hours_ahead(20)),
        }),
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
fn refund_drift(at: Clock, key: &TicketKey) -> Thread {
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

fn bulk_export(at: Clock, key: &TicketKey) -> Thread {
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
fn locale_fallback_review(at: Clock) -> Thread {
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
fn qa_environment_note(at: Clock) -> Thread {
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

#[cfg(test)]
mod tests {
    use super::*;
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
                            (Action::ShareStack { repo, numbers }, Context::PullRequest(pr)) => {
                                &pr.repo == repo && numbers.contains(&pr.number)
                            }
                            _ => false,
                        });
                assert!(found, "{action:?} in {}", thread.id);
            }
        }
    }
}
