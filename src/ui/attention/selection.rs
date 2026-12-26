//! Which step or item is selected, and how it holds while the list changes
//! around it.

use crate::{
    domain::{Thread, ThreadId},
    ui::{
        AppState,
        attention::{
            choice::Choice,
            items::{self, Item},
            requests::{self, Request},
        },
        navigator::RailView,
        view::{self, Section, Shelf},
    },
};
use dioxus::prelude::*;
use std::sync::Arc;

/// The sidebar's row of item `id`
pub fn row_id(id: &ThreadId) -> String {
    format!("side-{id}")
}

/// The row of step `id` under its item
pub fn step_id(id: &str) -> String {
    format!("step-{id}")
}

/// The steps that ended while the user is on their item, so its list shows
/// what is behind them until they move to another item. Replies are written in
/// Slack, GitHub, or Jira, so a step leaving the inbox is what tells that it
/// is over, whoever ended it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Finished {
    item: Option<ThreadId>,
    /// Each step's id and label
    steps: Vec<(String, String)>,
}

/// What the sidebar lists as the user's move, and what the main pane shows
#[derive(Clone, Copy)]
pub struct AttentionState {
    /// Everything that needs the user
    pub requests: Memo<Vec<Request>>,
    /// The items the sidebar lists as the user's move
    pub items: Memo<Vec<Item>>,
    /// The id of the step on show, or that would be if no item were `opened`
    pub selected: Memo<Option<String>>,
    choice: Signal<Choice>,
    /// The item on show as a whole instead of a step
    pub opened: Signal<Option<ThreadId>>,
    finished: Signal<Finished>,
}

pub fn use_attention_state(
    threads: Memo<Arc<[Arc<Thread>]>>,
    unread_only: Signal<bool>,
) -> AttentionState {
    let choice = use_signal(Choice::default);
    let opened = use_signal(|| None::<ThreadId>);
    let requests = use_memo(move || requests::requests(&threads.read()));
    let items = use_memo(move || {
        let items = items::items(&threads.read(), &requests.read());
        let (choice, opened) = (choice.read(), opened.read());
        items::listed(items, unread_only(), |item| {
            opened.as_ref().map_or_else(
                || item.steps.iter().any(|step| choice.is(&step.id)),
                |opened| *opened == item.thread.id,
            )
        })
    });
    let selected = use_memo(move || choice.read().resolve_or_first(&items.read()));
    AttentionState {
        requests,
        items,
        selected,
        choice,
        opened,
        finished: use_signal(Finished::default),
    }
}

impl AttentionState {
    /// The selected step, unless an item is on show as a whole
    pub fn selected_request(self) -> Option<Request> {
        if self.opened.read().is_some() {
            return None;
        }
        let selected = self.selected.read();
        let items = self.items.read();
        items::steps(&items)
            .find(|step| Some(&step.id) == selected.as_ref())
            .cloned()
    }

    /// The steps of item `id` that ended while the user is on it, as their ids
    /// and labels. One that came back, as after Undo, is not finished.
    pub fn finished(self, id: &ThreadId) -> Vec<(String, String)> {
        let finished = self.finished.read();
        if finished.item.as_ref() != Some(id) {
            return Vec::new();
        }
        let requests = self.requests.read();
        finished
            .steps
            .iter()
            .filter(|(step, _)| !requests.iter().any(|request| request.id == *step))
            .cloned()
            .collect()
    }

    /// Keeps the selected step chosen, so the list can change around it. It
    /// reads the memos, as a peek misses a choice made since they last ran.
    pub fn keep_choice(mut self) {
        let kept = Choice::new(self.selected.read().clone(), &self.items.read());
        if *self.choice.peek() != kept {
            self.choice.set(kept);
        }
    }

    /// Forgets the finished steps once the user is on another item than `id`
    fn move_to(mut self, id: &ThreadId) {
        if self.finished.peek().item.as_ref() != Some(id) {
            self.finished.set(Finished {
                item: Some(id.clone()),
                steps: Vec::new(),
            });
        }
    }

    /// Adds the steps of `before` that the inbox no longer has to the
    /// finished ones, if all of them belong to one item.
    pub fn finish(mut self, item: &ThreadId, before: Vec<(String, String)>) {
        let gone = {
            let requests = self.requests.read();
            before
                .into_iter()
                .filter(|(id, _)| !requests.iter().any(|request| request.id == *id))
                .collect::<Vec<_>>()
        };
        if gone.is_empty() {
            return;
        }
        self.move_to(item);
        let mut finished = self.finished.write();
        for step in gone {
            if !finished.steps.contains(&step) {
                finished.steps.push(step);
            }
        }
    }
}

impl AppState {
    /// The user's moves are on screen, one step at a time. A search replaces
    /// them with its results.
    pub fn attends(self) -> bool {
        *self.section.read() == Section::Attention && self.active_query.read().is_none()
    }

    /// The item on show as a whole, while the user's moves are on screen: the
    /// one the user opened, or the first one when none of them has a step
    pub fn opened_thread(self) -> Option<Arc<Thread>> {
        let Some(opened) = self.attention.opened.read().clone() else {
            if self.attention.selected.read().is_some() {
                return None;
            }
            let items = self.attention.items.read();
            return items.first().map(|item| Arc::clone(&item.thread));
        };
        let threads = self.threads.read();
        threads.iter().find(|thread| thread.id == opened).cloned()
    }

    /// The item the main pane shows, as a whole or by one of its steps
    pub fn attended(self) -> Option<ThreadId> {
        self.opened_thread().map_or_else(
            || {
                self.attention
                    .selected_request()
                    .map(|request| request.thread.id.clone())
            },
            |thread| Some(thread.id.clone()),
        )
    }

    /// Shows step `id`, and its item in the right sidebar.
    pub fn select_request(self, id: &str) {
        let AttentionState {
            requests,
            items,
            mut choice,
            mut opened,
            ..
        } = self.attention;
        let Some(thread) = requests
            .read()
            .iter()
            .find(|request| request.id == id)
            .map(|request| request.thread.id.clone())
        else {
            return;
        };
        self.show(Section::Attention);
        let before = self.active();
        choice.set(Choice::new(Some(id.to_owned()), &items.read()));
        opened.set(None);
        self.turn_to(before.as_ref(), &thread);
    }

    /// Shows item `id`: its first step, or the whole item when it asks for
    /// nothing. An item already on show by a step keeps that step.
    pub fn select_item(self, id: &ThreadId) {
        let current = self.attention.selected_request();
        if self.attends() && current.is_some_and(|step| step.thread.id == *id) {
            return;
        }
        let first = self
            .attention
            .requests
            .read()
            .iter()
            .find(|request| request.thread.id == *id)
            .map(|request| request.id.clone());
        match first {
            Some(step) => self.select_request(&step),
            None => self.open_whole(id),
        }
    }

    /// Shows item `id` as a whole, with all its sources.
    pub fn open_whole(self, id: &ThreadId) {
        let AttentionState {
            requests,
            items,
            mut choice,
            mut opened,
            ..
        } = self.attention;
        self.show(Section::Attention);
        let before = self.active();
        // Its own steps take over once the item is not on show as a whole.
        let current = self.attention.selected_request();
        let first = current.filter(|step| step.thread.id == *id).or_else(|| {
            let requests = requests.read();
            requests.iter().find(|step| step.thread.id == *id).cloned()
        });
        if let Some(step) = first {
            choice.set(Choice::new(Some(step.id), &items.read()));
        }
        opened.set(Some(id.clone()));
        self.turn_to(before.as_ref(), id);
    }

    fn turn_to(self, before: Option<&ThreadId>, id: &ThreadId) {
        self.attention.move_to(id);
        if before != Some(id) {
            self.show_rail(RailView::Details);
        }
    }

    /// Lets the item on show keep its place when the unread filter changes,
    /// unless the filter is there to hide it.
    pub fn refilter_requests(self) {
        let shown = self
            .opened_thread()
            .or_else(|| Some(self.attention.selected_request()?.thread));
        let hides = shown
            .is_some_and(|thread| Shelf::of(thread.state).is_none() && !view::is_unread(&thread));
        let AttentionState {
            mut choice,
            mut opened,
            ..
        } = self.attention;
        if hides && !*self.unread_only.peek() {
            choice.set(Choice::default());
            opened.set(None);
        } else {
            self.attention.keep_choice();
        }
    }

    /// Whether the user's moves are on screen right now, without subscribing
    pub fn attends_now(self) -> bool {
        *self.section.peek() == Section::Attention
            && self
                .query
                .peek()
                .as_deref()
                .is_none_or(|query| query.trim().is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::Context,
        ui::{
            attention::tests::{ELZA, HOLDS},
            tests::{Screen, fixture_threads},
        },
    };
    use claims::{assert_none, assert_some_eq};
    use jiff::Timestamp;

    #[test]
    fn the_unread_filter_keeps_the_item_being_read() {
        let mut threads = fixture_threads();
        for thread in &mut threads {
            let unread = thread.title == HOLDS;
            for entry in &mut thread.contexts {
                entry.unread = unread.then_some(Timestamp::UNIX_EPOCH);
            }
        }
        let mut screen = Screen::start(threads.clone());
        screen.select(ELZA);
        screen.after(AppState::toggle_unread_only);
        assert_eq!(screen.rows(), [HOLDS]);
        assert_some_eq!(screen.selected(), ELZA);

        for entry in threads.iter_mut().flat_map(|thread| &mut thread.contexts) {
            entry.unread = None;
        }
        screen.sync(threads);
        assert_eq!(screen.rows(), [HOLDS], "read while on show");

        let waiting = screen.state.groups.peek().waiting[0].id.clone();
        screen.after(|state| state.select_item(&waiting));
        assert_eq!(screen.rows(), Vec::<String>::new(), "the user left it");

        // Turning the filter on hides a read item that shows as a whole
        let holds = screen.id(HOLDS);
        screen.after(AppState::toggle_unread_only);
        screen.after(|state| state.open_whole(&holds));
        screen.after(AppState::toggle_unread_only);
        assert_eq!(screen.rows(), Vec::<String>::new());
        assert_none!(screen.active());
    }

    #[test]
    fn an_item_without_a_step_shows_as_a_whole_when_no_other_has_one() {
        let mut threads = fixture_threads();
        threads.retain(|thread| thread.title == HOLDS);
        for thread in &mut threads {
            thread.actions.clear();
            thread
                .contexts
                .retain(|entry| matches!(entry.context, Context::Note(_)));
        }
        let mut screen = Screen::start(threads.clone());
        let holds = screen.id(HOLDS);
        assert_none!(screen.selected());
        assert_eq!(screen.active(), Some(holds.clone()));

        // It stays while the user reads it, though the filter would hide it
        for entry in threads.iter_mut().flat_map(|thread| &mut thread.contexts) {
            entry.unread = Some(Timestamp::UNIX_EPOCH);
        }
        screen.sync(threads.clone());
        screen.after(AppState::toggle_unread_only);
        for entry in threads.iter_mut().flat_map(|thread| &mut thread.contexts) {
            entry.unread = None;
        }
        screen.sync(threads);
        assert_eq!(screen.rows(), [HOLDS]);
        assert_eq!(screen.active(), Some(holds));
    }
}
