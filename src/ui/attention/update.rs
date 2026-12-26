//! How the selection follows the inbox: what the user finished or put away
//! hands over to what comes next.

use crate::{
    domain::{Thread, ThreadId},
    ui::{
        AppState,
        attention::selection::{row_id, step_id},
        send_eval,
        view::Shelf,
    },
};
use dioxus::prelude::*;

/// Focuses an element once what had the focus leaves. It receives the data
/// attribute that names what leaves, its value, and the element's id. Focus
/// that is anywhere else stays there, and so does the page while a menu or
/// dialog is open.
const FOCUS_IF_LOST_SCRIPT: &str = "const [kind, gone, next] = await dioxus.recv(); \
    const check = (tries) => { const active = document.activeElement; \
    if (active !== null && active !== document.body) { \
    if (tries > 0 && active.closest(`[data-${kind}]`)?.dataset[kind] === gone) requestAnimationFrame(() => check(tries - 1)); \
    return; } \
    if (document.querySelector('[role=menu], [role=dialog]') !== null) return; \
    const element = document.getElementById(next); \
    if (element) element.focus({ preventScroll: true }); \
    else if (tries > 0) requestAnimationFrame(() => check(tries - 1)); }; \
    requestAnimationFrame(() => check(10)); return true;";

impl AppState {
    /// Applies an inbox update and keeps the selection in place around it.
    /// A step or item that is over hands over to what comes next, with the
    /// keyboard focus if it was there.
    pub fn on_inbox_update(self, apply: impl FnOnce()) {
        if !self.attends_now() {
            apply();
            self.forget_removed_item();
            return;
        }
        match self.opened_thread() {
            Some(opened) => self.update_around_item(&opened, apply),
            None => self.update_around_step(apply),
        }
    }

    /// Without this, an item that left the inbox while another section was on
    /// show would leave the main pane empty.
    fn forget_removed_item(self) {
        let mut opened = self.attention.opened;
        if opened.peek().is_some() && self.opened_thread().is_none() {
            opened.set(None);
        }
    }

    fn update_around_step(self, apply: impl FnOnce()) {
        self.attention.keep_choice();
        let Some(before) = self.attention.selected_request() else {
            apply();
            return;
        };
        let item = &before.thread.id;
        let steps = self
            .attention
            .requests
            .read()
            .iter()
            .filter(|request| request.thread.id == *item)
            .map(|request| (request.id.clone(), request.summary()))
            .collect::<Vec<_>>();
        apply();
        // Propagate the memo chain (inbox -> threads -> requests -> items ->
        // selected) in order so each memo recomputes once and caches the
        // result for render.
        let _ = self.threads.read();
        self.attention.finish(item, steps);
        let _ = self.attention.items.read();
        let Some(next) = self.attention.selected_request() else {
            return;
        };
        if next.id != before.id {
            send_eval(
                FOCUS_IF_LOST_SCRIPT,
                ("request", before.id, step_id(&next.id)),
            );
        }
    }

    /// Follows the item on show as a whole. One that becomes the user's move
    /// again goes on with its first step; one put away hands over to its
    /// neighbor in the list it left.
    fn update_around_item(self, before: &Thread, apply: impl FnOnce()) {
        let home = Shelf::of(before.state);
        let listed = self.home_rows(home);
        let mut opened = self.attention.opened;
        // One that shows for want of a step keeps its place from here on.
        if opened.peek().is_none() {
            opened.set(Some(before.id.clone()));
        }
        apply();
        let after = self.opened_thread();
        let Some(after) = after else {
            opened.set(None);
            return;
        };
        let now = Shelf::of(after.state);
        if now == home {
            return;
        }
        if now.is_none() {
            opened.set(None);
            self.select_item(&after.id);
            return;
        }
        let staying = self.home_rows(home);
        let next = listed
            .iter()
            .position(|id| *id == before.id)
            .and_then(|at| {
                let (earlier, later) = listed.split_at_checked(at)?;
                let mut near = later.iter().chain(earlier.iter().rev());
                near.find(|id| staying.contains(id)).cloned()
            });
        opened.set(None);
        if let Some(next) = next {
            self.select_item(&next);
            send_eval(
                FOCUS_IF_LOST_SCRIPT,
                ("item", before.id.to_string(), row_id(&next)),
            );
        }
    }

    /// The items on shelf `which`, or without one the user's moves, in the
    /// order the sidebar lists them
    fn home_rows(self, which: Option<Shelf>) -> Vec<ThreadId> {
        let Some(which) = which else {
            let listed = self.attention.items.read();
            return listed.iter().map(|item| item.thread.id.clone()).collect();
        };
        let groups = self.groups.read();
        let ids = groups.shelf(which).iter().map(|thread| thread.id.clone());
        ids.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{Context, ThreadState, Turn},
        ui::{
            attention::tests::{ELZA, HOLDS},
            tests::{Screen, fixture_threads},
            view::Section,
        },
    };
    use claims::{assert_none, assert_some, assert_some_eq};
    use jiff::Timestamp;
    use std::sync::Arc;

    /// The fixtures once Elza's question is answered or marked done
    fn elza_answered() -> Vec<Thread> {
        let mut threads = fixture_threads();
        for entry in threads
            .iter_mut()
            .filter(|thread| thread.title == HOLDS)
            .flat_map(|thread| &mut thread.contexts)
            .filter(|entry| matches!(entry.context, Context::Slack(_)))
        {
            entry.turn = Turn::Done;
        }
        threads
    }

    fn with_state(title: &str, state: ThreadState) -> Vec<Thread> {
        let mut threads = fixture_threads();
        for thread in threads.iter_mut().filter(|thread| thread.title == title) {
            thread.state = state;
            thread.waiting = None;
        }
        threads
    }

    fn settled(title: &str) -> Vec<Thread> {
        let at = Timestamp::UNIX_EPOCH;
        with_state(title, ThreadState::Settled { at })
    }

    #[test]
    fn a_finished_step_hands_over_to_the_next_and_stays_listed_as_done() {
        let mut screen = Screen::start(fixture_threads());
        screen.select(ELZA);
        let holds = screen.id(HOLDS);
        let finished = |screen: &Screen| {
            screen
                .state
                .attention
                .finished(&screen.id(HOLDS))
                .into_iter()
                .map(|(_, label)| label)
                .collect::<Vec<_>>()
        };

        screen.sync(fixture_threads());
        assert_some_eq!(screen.selected(), ELZA);

        screen.sync(elza_answered());
        assert_some_eq!(screen.selected(), "Share for review · PR #214");
        assert_eq!(finished(&screen), [ELZA]);

        screen.sync(fixture_threads());
        assert_some_eq!(
            screen.selected(),
            "Share for review · PR #214",
            "it does not jump back"
        );
        assert_eq!(finished(&screen), Vec::<String>::new(), "it asks again");

        screen.sync(elza_answered());
        let other = assert_some!(screen.rows().into_iter().find(|title| title != HOLDS));
        let other = screen.id(&other);
        screen.after(|state| state.select_item(&other));
        screen.after(|state| state.select_item(&holds));
        assert_eq!(finished(&screen), Vec::<String>::new());
    }

    #[test]
    fn a_settled_item_hands_over_to_the_next_one() {
        let mut screen = Screen::start(fixture_threads());
        let rows = screen.rows();
        let at = assert_some!(rows.iter().position(|title| title == HOLDS));
        let next = screen.id(assert_some!(rows.get(at + 1)));

        screen.select(ELZA);
        screen.sync(settled(HOLDS));
        assert_eq!(screen.active(), Some(next.clone()));

        // The same while the item shows as a whole
        screen.sync(fixture_threads());
        let holds = screen.id(HOLDS);
        screen.after(|state| state.open_whole(&holds));
        assert_none!(screen.selected());
        assert_eq!(screen.active(), Some(holds));
        screen.sync(settled(HOLDS));
        assert_eq!(screen.active(), Some(next));
    }

    #[test]
    fn an_item_brought_back_from_a_shelf_goes_on_with_its_first_step() {
        let mut screen = Screen::start(settled(HOLDS));
        let holds = screen.id(HOLDS);
        screen.after(|state| state.select_item(&holds));
        assert_none!(screen.selected());
        assert_eq!(screen.active(), Some(holds.clone()));

        screen.sync(fixture_threads());
        assert_eq!(screen.active(), Some(holds));
        assert_some!(screen.selected());
    }

    #[test]
    fn an_item_removed_behind_another_section_gives_way_to_a_step() {
        let mut screen = Screen::start(fixture_threads());
        let holds = screen.id(HOLDS);
        screen.after(|state| state.open_whole(&holds));
        screen.after(|state| state.show(Section::MyPrs));
        let mut threads = fixture_threads();
        threads.retain(|thread| thread.title != HOLDS);
        screen.sync(threads);

        screen.after(|state| state.show(Section::Attention));
        assert_some!(screen.selected());
        assert_some!(screen.active());
    }

    #[test]
    fn a_waiting_item_put_away_hands_over_within_their_move() {
        let mut screen = Screen::start(fixture_threads());
        let waiting = screen
            .state
            .groups
            .peek()
            .waiting
            .iter()
            .map(|thread| (thread.id.clone(), thread.title.clone()))
            .collect::<Vec<_>>();
        let [(first, title), (second, _), ..] = waiting.as_slice() else {
            panic!("two waiting fixtures");
        };
        screen.after(|state| state.select_item(first));
        screen.sync(settled(title));
        assert_eq!(screen.active().as_ref(), Some(second));
    }

    /// A sync can arrive before anything rendered the choice
    #[test]
    fn a_sync_right_after_a_choice_keeps_it() {
        let mut screen = Screen::start(fixture_threads());
        let id = screen.request(ELZA);
        let threads = fixture_threads()
            .into_iter()
            .map(Arc::new)
            .collect::<Vec<_>>();
        screen.after(|state| {
            state.select_request(&id);
            let mut next = state.inbox.peek().clone();
            next.revision = next.revision.saturating_add(1);
            next.threads = threads.into();
            state.receive(next);
        });
        assert_some_eq!(screen.selected(), ELZA);
    }
}
