use crate::domain::{Context, StatusCategory, Thread, TicketKey};
use jiff::Timestamp;
use std::{collections::HashMap, mem};

/// A move of one of the user's tickets that a refresh saw, with when
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SeenMove {
    /// Out of to do
    Left(Timestamp),
    /// Back to to do
    Returned(Timestamp),
}

/// Moves of the user's tickets out of and back to to do that a Jira fetch
/// shows
#[derive(Debug, Default)]
pub(in crate::sync) struct FetchedMoves {
    /// Out of to do since the cached fetch
    pub(in crate::sync) left: Vec<TicketKey>,
    /// Back to to do since the cached fetch
    pub(in crate::sync) returned: Vec<TicketKey>,
    /// Moves Tocca made that the fetch settles, with the category each
    /// ticket is in now
    pub(in crate::sync) ended: HashMap<TicketKey, StatusCategory>,
}

/// Moves of the user's tickets out of and back to to do that Jira refreshes
/// see
#[derive(Debug, Default)]
pub(in crate::sync) struct TicketMoves {
    /// Tickets Tocca itself moves, with when the move finished, until a
    /// fetch settles them
    by_tocca: HashMap<TicketKey, Option<Timestamp>>,
    /// The latest move seen of each ticket, until its asks follow
    seen: HashMap<TicketKey, SeenMove>,
}

impl TicketMoves {
    pub(super) fn begin(&mut self, key: TicketKey) {
        self.by_tocca.insert(key, None);
    }

    pub(super) fn finish(&mut self, key: &TicketKey, at: Timestamp) {
        if let Some(finished_at) = self.by_tocca.get_mut(key) {
            *finished_at = Some(at);
        }
    }

    pub(super) fn abandon(&mut self, key: &TicketKey) {
        self.by_tocca.remove(key);
    }

    /// The tickets Tocca moves that `incoming` Jira contexts settle: past to
    /// do, or back in to do by a change after the move finished. A to-do
    /// ticket last changed before then is a stale search result.
    pub(in crate::sync) fn ended_by_tocca(
        &self,
        incoming: &[Context],
    ) -> HashMap<TicketKey, StatusCategory> {
        if self.by_tocca.is_empty() {
            return HashMap::new();
        }
        incoming
            .iter()
            .filter_map(|context| {
                let Context::Ticket(ticket) = context else {
                    return None;
                };
                let finished_at = self.by_tocca.get(&ticket.key)?;
                let settled = ticket.category != StatusCategory::ToDo
                    || finished_at.is_some_and(|finished_at| ticket.updated_at > finished_at);
                settled.then(|| (ticket.key.clone(), ticket.category))
            })
            .collect()
    }

    /// Records `moves` as seen at `at`. Tocca's own moves out of to do end
    /// without counting, and a ticket Tocca still moves has not returned: its
    /// to-do status is a stale search result.
    pub(in crate::sync) fn observe(&mut self, moves: FetchedMoves, at: Timestamp) {
        let FetchedMoves {
            left,
            returned,
            ended,
        } = moves;
        for key in left {
            if !ended.contains_key(&key) {
                self.seen.insert(key, SeenMove::Left(at));
            }
        }
        for (key, category) in ended {
            self.by_tocca.remove(&key);
            // A stale fetch may have cached the ticket in to do already, so
            // `returned` can lack it
            if category == StatusCategory::ToDo {
                self.seen.insert(key, SeenMove::Returned(at));
            }
        }
        for key in returned {
            if !self.by_tocca.contains_key(&key) {
                self.seen.insert(key, SeenMove::Returned(at));
            }
        }
    }

    pub(super) fn has_seen(&self) -> bool {
        !self.seen.is_empty()
    }

    pub(super) fn take_seen(&mut self) -> HashMap<TicketKey, SeenMove> {
        mem::take(&mut self.seen)
    }

    /// Puts back moves that could not be followed, unless a later one
    /// replaced them
    pub(super) fn restore(&mut self, seen: HashMap<TicketKey, SeenMove>) {
        for (key, seen_move) in seen {
            self.seen.entry(key).or_insert(seen_move);
        }
    }
}

/// When a ticket of `thread` was last seen back in to do, unless another
/// ticket of the user's there is in progress
pub(super) fn returned_at(
    thread: &Thread,
    seen: &HashMap<TicketKey, SeenMove>,
) -> Option<Timestamp> {
    let mut latest = None;
    for context in &thread.contexts {
        let Context::Ticket(ticket) = &context.context else {
            continue;
        };
        if ticket.category == StatusCategory::InProgress && !ticket.not_mine {
            return None;
        }
        if let Some(SeenMove::Returned(at)) = seen.get(&ticket.key) {
            latest = latest.max(Some(*at));
        }
    }
    latest
}

/// The tickets of `thread` that Start moves in Jira.
pub(super) fn tickets_to_start(thread: &Thread) -> Vec<TicketKey> {
    thread
        .contexts
        .iter()
        .filter_map(|context| match &context.context {
            Context::Ticket(ticket) if ticket.moves_on_start() => Some(ticket.key.clone()),
            _ => None,
        })
        .collect()
}
