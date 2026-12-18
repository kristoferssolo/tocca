//! Slack threads that mention no ticket

use crate::{
    domain::{ChannelKind, Thread, ThreadState, Turn},
    fixtures::builders::{Clock, anete, dace, elza, me, message, rihards, slack_thread},
};

/// Slack threads that mention no ticket: a channel question, a DM, a group
/// waiting on others, and a settled one.
pub(super) fn conversations(at: Clock) -> [Thread; 4] {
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
