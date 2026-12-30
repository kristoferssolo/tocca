//! The work items that are the user's move, each with its open requests as
//! the steps to take.

use crate::{
    domain::{Context, Thread, ThreadId, ThreadState, Ticket},
    ui::{
        attention::requests::{Kind, Request},
        view,
    },
};
use jiff::Timestamp;
use std::{cmp::Reverse, collections::HashMap, sync::Arc};

/// A work item that is the user's move, and what it asks for in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub thread: Arc<Thread>,
    /// Empty when nothing in the item asks for a step, as when another item
    /// already shares its stack of pull requests
    pub steps: Vec<Request>,
}

impl Item {
    /// When its first step was asked, else when the item last changed
    pub fn at(&self) -> Timestamp {
        self.steps
            .first()
            .map_or(self.thread.updated_at, |step| step.at)
    }

    /// Its tickets with their places in [`Thread::contexts`], whether or not
    /// they ask for anything, as a ticket with an open pull request does not.
    /// One that a step already names is left out.
    pub fn tickets(&self) -> impl Iterator<Item = (usize, &Ticket)> {
        let contexts = self.thread.contexts.iter().enumerate();
        contexts.filter_map(|(index, entry)| match &entry.context {
            Context::Ticket(ticket) if !self.names_ticket(index) => Some((index, ticket)),
            _ => None,
        })
    }

    fn names_ticket(&self, index: usize) -> bool {
        self.steps
            .iter()
            .any(|step| step.context == index && matches!(step.kind, Kind::Start | Kind::Continue))
    }
}

/// The items of `threads` that are the user's move, with `requests` as their
/// steps. An item goes where its most pressing step would, so items follow
/// the order of `requests`; those without a step come last, newest first.
pub fn items(threads: &[Arc<Thread>], requests: &[Request]) -> Vec<Item> {
    let mut found: Vec<Item> = Vec::new();
    let mut places: HashMap<&ThreadId, usize> = HashMap::new();
    for request in requests {
        let place = *places.entry(&request.thread.id).or_insert_with(|| {
            found.push(Item {
                thread: Arc::clone(&request.thread),
                steps: Vec::new(),
            });
            found.len().saturating_sub(1)
        });
        if let Some(item) = found.get_mut(place) {
            item.steps.push(request.clone());
        }
    }
    let mut idle = threads
        .iter()
        .filter(|thread| matches!(thread.state, ThreadState::Inbox | ThreadState::Todo))
        .filter(|thread| !places.contains_key(&thread.id))
        .map(|thread| Item {
            thread: Arc::clone(thread),
            steps: Vec::new(),
        })
        .collect::<Vec<_>>();
    idle.sort_by_key(|item| Reverse(item.thread.updated_at));
    found.extend(idle);
    found
}

/// The items to list: all of them, or only the unread ones and the one
/// `keep` accepts, which the user is reading.
pub fn listed(items: Vec<Item>, unread_only: bool, keep: impl Fn(&Item) -> bool) -> Vec<Item> {
    if !unread_only {
        return items;
    }
    items
        .into_iter()
        .filter(|item| view::is_unread(&item.thread) || keep(item))
        .collect()
}

/// Every step of `items` in order
pub fn steps(items: &[Item]) -> impl DoubleEndedIterator<Item = &Request> {
    items.iter().flat_map(|item| &item.steps)
}

/// The step to take after `id`: the next of the same item, else one that was
/// skipped there, else the first of the next item, else of the first one.
/// `None` when `id` is the only step left.
pub fn after<'a>(items: &'a [Item], id: &str) -> Option<&'a Request> {
    let has = |item: &Item| item.steps.iter().any(|step| step.id == id);
    let at = items.iter().position(has)?;
    let (before, rest) = items.split_at_checked(at)?;
    let (item, later) = rest.split_first()?;
    let place = item.steps.iter().position(|step| step.id == id)?;
    item.steps
        .get(place.saturating_add(1))
        .or_else(|| item.steps.first().filter(|step| step.id != id))
        .or_else(|| {
            let mut others = later.iter().chain(before);
            others.find_map(|item| item.steps.first())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::Turn,
        ui::{
            attention::{
                requests::{requests, tests::EXPIRY},
                tests::HOLDS,
            },
            tests::fixture_threads,
            view::tests::fixture,
        },
    };
    use claims::{assert_none, assert_some, assert_some_eq};
    use std::slice;

    fn found(threads: Vec<Thread>) -> Vec<Item> {
        let threads = threads.into_iter().map(Arc::new).collect::<Vec<_>>();
        items(&threads, &requests(&threads))
    }

    fn labels(item: &Item) -> Vec<String> {
        item.steps.iter().map(Request::label).collect()
    }

    #[test]
    fn a_ticket_with_several_requests_is_one_item_with_its_steps_in_order() {
        let items = found(fixture_threads());
        let holds = items
            .iter()
            .filter(|item| item.thread.title == HOLDS)
            .collect::<Vec<_>>();
        assert_eq!(holds.len(), 1);
        assert_eq!(
            labels(assert_some!(holds.first())),
            [
                "Reply to Rihards",
                "Reply to Elza",
                "Share for review",
                "Move to In review",
            ]
        );
        assert!(
            items.is_sorted_by_key(|item| item.steps.first().map(|step| step.kind.group())),
            "someone waiting for an answer comes before the user's own work"
        );
    }

    /// The holds ticket waits on its pull request, so no step is about it.
    #[test]
    fn a_ticket_is_listed_once_whether_or_not_it_asks_for_a_step() {
        let keys = |item: &Item| {
            let tickets = item.tickets();
            tickets
                .map(|(_, ticket)| ticket.key.to_string())
                .collect::<Vec<_>>()
        };
        let mut holds = fixture(HOLDS);
        holds.actions.clear();
        for entry in &mut holds.contexts {
            if matches!(entry.context, Context::Ticket(_)) {
                entry.turn = Turn::Theirs;
                entry.ask = None;
            }
        }
        let items = found(vec![holds.clone()]);
        let item = assert_some!(items.first());
        assert_eq!(labels(item), ["Reply to Rihards", "Reply to Elza"]);
        assert_eq!(keys(item), ["ORB-2108"]);

        for entry in &mut holds.contexts {
            if matches!(entry.context, Context::Ticket(_)) {
                entry.turn = Turn::Mine;
            }
        }
        let items = found(vec![holds]);
        let item = assert_some!(items.first());
        assert!(labels(item).contains(&"Continue ORB-2108".to_owned()));
        assert_eq!(keys(item), [""; 0], "its step names it");
    }

    #[test]
    fn open_items_without_a_step_stay_listed_and_set_aside_ones_do_not() {
        let threads = fixture_threads();
        let mut open = threads
            .iter()
            .filter(|thread| matches!(thread.state, ThreadState::Inbox | ThreadState::Todo))
            .map(|thread| thread.id.clone())
            .collect::<Vec<_>>();
        let mut listed = found(threads)
            .into_iter()
            .map(|item| item.thread.id.clone())
            .collect::<Vec<_>>();
        open.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        listed.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        assert_eq!(listed, open);

        // The stack is shared from one of the two items only
        let mut shared = fixture(EXPIRY);
        for entry in &mut shared.contexts {
            entry.turn = Turn::Theirs;
            entry.ask = None;
        }
        let other = Thread {
            id: ThreadId::from_stored("ticket:ORB-9999".to_owned()),
            ..shared.clone()
        };
        let items = found(vec![shared, other]);
        assert_eq!(items.len(), 2);
        assert_eq!(assert_some!(items.last()).steps, []);
    }

    #[test]
    fn the_next_step_stays_on_the_item_until_nothing_is_left_there() {
        let items = found(vec![fixture(HOLDS), fixture(EXPIRY)]);
        let at = assert_some!(items.iter().position(|item| item.thread.title == HOLDS));
        let holds = &items[at];
        let other = &items[1 - at];
        let next = |id: &str| after(&items, id).map(|step| step.id.clone());

        assert_some_eq!(next(&holds.steps[0].id), holds.steps[1].id);
        assert_some_eq!(
            next(&holds.steps[3].id),
            holds.steps[0].id,
            "a skipped step comes back before another item"
        );

        let single = Item {
            thread: Arc::clone(&holds.thread),
            steps: vec![holds.steps[0].clone()],
        };
        let pair = [other.clone(), single.clone()];
        assert_some_eq!(
            after(&pair, &single.steps[0].id).map(|step| step.id.clone()),
            other.steps[0].id
        );
        assert_none!(after(slice::from_ref(&single), &single.steps[0].id));
    }
}
