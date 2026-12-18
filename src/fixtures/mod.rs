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
#[cfg(test)]
mod tests;

use crate::{
    domain::{Context, Thread, TicketKey, Turn},
    fixtures::{
        billing::{invoice_footer, refund_drift, statement_dates, vat_rounding},
        builders::{Clock, me},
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
