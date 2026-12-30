//! Keys on the user's moves. What a key does to one source applies to the
//! step the focus is on, or else to the selected one; actions on the whole
//! work item run as they do in the outline.

use crate::ui::{
    AppState,
    attention::{
        pane::{Ending, PANE_ID},
        requests::Request,
        selection::{row_id, step_id},
    },
    detail::composer_id,
    navigator,
    shortcuts::{
        focus,
        keymap::Command,
        run::{Focused, Place, open_in_browser, step_row},
    },
    view,
};
use dioxus::prelude::*;

impl AppState {
    /// The step keys act on, unless the focus is on an item without one or on
    /// a source's own row, or the pane shows a whole item.
    pub fn focused_request(self, on: &Focused) -> Option<Request> {
        if !self.attends() || on.source.is_some() {
            return None;
        }
        let Some(id) = &on.request else {
            let selected = self.attention.selected_request();
            return selected.filter(|_| on.item.is_none());
        };
        let requests = self.attention.requests.read();
        requests.iter().find(|request| request.id == *id).cloned()
    }

    /// Moves to the next or previous item of the sidebar: the user's moves,
    /// then the items on open shelves.
    pub fn step_side(self, on: &Focused, forward: bool) {
        let current = on.item.clone().or_else(|| self.active());
        let rows = self
            .attention
            .items
            .read()
            .iter()
            .map(|item| item.thread.id.clone())
            .chain(navigator::shelved_ids(
                &self.groups.read(),
                self.shelves.read().as_ref(),
                *self.settled_shown.read(),
            ))
            .collect::<Vec<_>>();
        if let Some(next) = step_row(&rows, current.as_ref(), forward) {
            self.select_item(next);
            focus(if on.place == Place::Pane {
                PANE_ID.to_owned()
            } else {
                row_id(next)
            });
        }
    }

    /// Runs `command` on `request`, or returns `false` when it is for the
    /// whole work item.
    pub fn run_on_request(self, command: Command, request: &Request, on: &Focused) -> bool {
        // An item's row marks the whole item, as its menu does.
        if command == Command::ToggleRead && on.place == Place::Side {
            return false;
        }
        let Some(source) = request.source() else {
            return true;
        };
        self.select_request(&request.id);
        match command {
            Command::ToggleItem if on.place == Place::Pane => focus(step_id(&request.id)),
            Command::ToggleItem => focus(PANE_ID.to_owned()),
            Command::NextTab => self.step_related(request, on, true),
            Command::PreviousTab => self.step_related(request, on, false),
            Command::TabDone => {
                if let Some(ending) = Ending::of(request) {
                    self.end(ending);
                }
            }
            Command::OpenInBrowser => {
                if let Some(url) = view::context_url(&source.context) {
                    open_in_browser(url.to_owned());
                }
            }
            Command::ToggleRead => {
                self.toggle_read_of(
                    &request.thread,
                    view::readable_keys(&request.thread, [request.context]),
                );
            }
            Command::AddNote => {
                let id = &request.thread.id;
                self.go_to(id, Some(source.context.key()));
                focus(composer_id(Some(id)));
            }
            Command::Snooze => {
                self.toggle_snooze_menu(format!("snooze-detail-{}", request.thread.id));
            }
            _ => return false,
        }
        true
    }

    /// Selects the next or previous step of the same work item, around the
    /// ends.
    fn step_related(self, request: &Request, on: &Focused, forward: bool) {
        let related = {
            let requests = self.attention.requests.read();
            requests
                .iter()
                .filter(|other| other.thread.id == request.thread.id)
                .map(|other| other.id.clone())
                .collect::<Vec<_>>()
        };
        let at = related.iter().position(|id| *id == request.id);
        let target = if forward {
            at.and_then(|at| related.get(at.saturating_add(1)))
                .or_else(|| related.first())
        } else {
            at.and_then(|at| related.get(at.checked_sub(1)?))
                .or_else(|| related.last())
        };
        if let Some(id) = target {
            self.select_request(id);
            focus(if on.place == Place::Pane {
                PANE_ID.to_owned()
            } else {
                step_id(id)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::Context,
        ui::{
            attention::tests::{ELZA, HOLDS},
            navigator::Side,
            shortcuts::run::Fits,
            tests::{Screen, fixture_threads},
            view::{HandUnread, Section, Shelf},
        },
    };
    use claims::{assert_none, assert_some, assert_some_eq};
    use jiff::Timestamp;
    use std::collections::HashSet;

    #[test]
    fn keys_step_through_items_and_past_them_to_open_shelves() {
        let mut screen = Screen::start(fixture_threads());
        let rows = screen.rows();
        let nowhere = Focused::default();
        assert_eq!(screen.active(), Some(screen.id(&rows[0])));

        screen.press(Command::NextItem, &nowhere);
        assert_eq!(screen.active(), Some(screen.id(&rows[1])));
        let on_third = Focused {
            item: Some(screen.id(&rows[2])),
            place: Place::Side,
            ..Focused::default()
        };
        screen.press(Command::PreviousItem, &on_third);
        assert_eq!(screen.active(), Some(screen.id(&rows[1])));

        for _ in 0..rows.len() + 3 {
            screen.press(Command::NextItem, &nowhere);
        }
        let last = assert_some!(rows.last());
        assert_eq!(screen.active(), Some(screen.id(last)));

        // The key brings the narrow window's sidebar up with the shelf
        screen.press(Command::Snoozed, &nowhere);
        assert_some_eq!(*screen.state.drawer.peek(), Side::Left);
        assert!(screen.state.shelf_open(Shelf::Snoozed));
        screen.press(Command::Snoozed, &nowhere);
        assert_some_eq!(*screen.state.drawer.peek(), Side::Left);
        assert!(!screen.state.shelf_open(Shelf::Snoozed));
        screen.after(|state| {
            state.press_shelf(Shelf::Snoozed);
            state.close_drawer();
        });
        screen.press(Command::Snoozed, &nowhere);
        assert!(screen.state.shelf_open(Shelf::Snoozed), "it was hidden");

        // Beside the pane it only makes way for the shelf
        let wide = Focused {
            fits: Fits {
                left: true,
                right: false,
            },
            ..Focused::default()
        };
        screen.after(|state| state.toggle_drawer(Side::Right));
        screen.press(Command::Snoozed, &wide);
        assert_none!(*screen.state.drawer.peek());
        assert!(!screen.state.shelf_open(Shelf::Snoozed));
        screen.press(Command::Snoozed, &wide);
        assert!(screen.state.shelf_open(Shelf::Snoozed));
        screen.press(Command::NextItem, &nowhere);
        let snoozed = assert_some!(screen.state.groups.peek().snoozed.first().cloned());
        assert!(screen.state.shelf_open(Shelf::Snoozed));
        assert_eq!(screen.active(), Some(snoozed.id.clone()));
    }

    #[test]
    fn a_key_on_the_sidebar_comes_back_from_another_section() {
        let mut screen = Screen::start(fixture_threads());
        screen.after(|state| state.show(Section::MyPrs));
        let on_holds = Focused {
            item: Some(screen.id(HOLDS)),
            place: Place::Side,
            ..Focused::default()
        };
        screen.press(Command::ToggleItem, &on_holds);
        assert_eq!(*screen.state.section.peek(), Section::Attention);
        assert_eq!(screen.active(), Some(screen.id(HOLDS)));
    }

    #[test]
    fn tab_keys_go_around_the_steps_of_one_item() {
        let mut screen = Screen::start(fixture_threads());
        screen.select(ELZA);
        let mut seen = HashSet::new();
        for _ in 0..4 {
            screen.press(Command::NextTab, &Focused::default());
            seen.insert(assert_some!(screen.selected()));
        }
        assert_eq!(seen.len(), 4);
        assert_some_eq!(screen.selected(), ELZA);
        assert_eq!(screen.active(), Some(screen.id(HOLDS)));
    }

    #[test]
    fn the_read_key_on_an_items_row_is_for_the_whole_item() {
        let mut threads = fixture_threads();
        for thread in threads.iter_mut().filter(|thread| thread.title == HOLDS) {
            for entry in &mut thread.contexts {
                let unread = matches!(entry.context, Context::Slack(_));
                entry.unread = unread.then_some(Timestamp::UNIX_EPOCH);
            }
        }
        let screen = Screen::start(threads);
        let state = screen.state;
        let mut on = Focused {
            item: Some(screen.id(HOLDS)),
            request: Some(screen.request("Reply to Rihards · PR #214 · 2 comments")),
            place: Place::Side,
            ..Focused::default()
        };
        screen.in_runtime(|| state.run(Command::ToggleRead, &on));
        assert_eq!(*state.hand_unread.peek(), HandUnread::default());

        on.place = Place::Step;
        screen.in_runtime(|| state.run(Command::ToggleRead, &on));
        assert_ne!(*state.hand_unread.peek(), HandUnread::default());
    }

    /// Rendering afterwards would send the request to the real backend, so this
    /// looks at the request only.
    #[test]
    fn done_marks_the_source_and_not_the_work_item() {
        let mut screen = Screen::start(fixture_threads());
        screen.select("Share for review · PR #214");
        screen.press(Command::TabDone, &Focused::default());
        assert_none!(
            screen.state.pending_status.peek().as_ref(),
            "a fix does not end with its source"
        );

        screen.select(ELZA);
        let source = {
            let selected = assert_some!(screen.state.attention.selected_request());
            assert_some!(selected.source()).context.key()
        };
        let state = screen.state;
        screen.in_runtime(|| state.run(Command::TabDone, &Focused::default()));
        assert_some_eq!(state.pending_status.peek().as_ref(), &source);
        assert!(source.starts_with("slack:"), "{source}");

        // On the ticket's own row it marks the ticket, not the step on show
        let ticket = {
            let threads = state.threads.peek();
            let holds = assert_some!(threads.iter().find(|thread| thread.title == HOLDS));
            let mut contexts = holds.contexts.iter().map(|entry| &entry.context);
            assert_some!(contexts.find(|context| matches!(context, Context::Ticket(_)))).key()
        };
        let on_ticket = Focused {
            item: Some(screen.id(HOLDS)),
            request: Some(screen.request(ELZA)),
            source: Some(ticket.clone()),
            place: Place::Step,
            ..Focused::default()
        };
        screen.in_runtime(|| {
            let mut pending = state.pending_status;
            pending.set(None);
            state.run(Command::TabDone, &on_ticket);
        });
        assert_some_eq!(state.pending_status.peek().as_ref(), &ticket);

        // The focus stays on the row while the tab keys go around all tabs
        let mut seen = HashSet::new();
        for _ in 0..4 {
            screen.in_runtime(|| state.run(Command::NextTab, &on_ticket));
            seen.insert(state.tabs.peek().get(&screen.id(HOLDS)).cloned());
        }
        assert_eq!(seen.len(), 4);
        assert!(seen.contains(&Some(ticket)), "it comes back around");
    }

    #[test]
    fn snoozing_from_the_list_opens_the_menu_beside_the_step() {
        let mut screen = Screen::start(fixture_threads());
        screen.select(ELZA);
        screen.press(Command::Snooze, &Focused::default());
        let menu = format!("snooze-detail-{}", screen.id(HOLDS));
        assert_some_eq!(screen.state.snooze_menu.peek().as_ref(), &menu);
    }
}
