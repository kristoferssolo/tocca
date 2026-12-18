//! Keys in Needs attention. What a key does to one source applies to the
//! request the focus is on, or else to the selected one; actions on the whole
//! work item run as they do in the outline.

use crate::{
    domain::ThreadId,
    ui::{
        AppState,
        attention::{reading, requests::Request, selection::row_id},
        detail::composer_id,
        outline::row_id as item_row_id,
        shortcuts::{
            focus,
            keymap::Command,
            run::{Focused, Place, open_in_browser, step_row},
        },
        view,
    },
};
use dioxus::prelude::*;

/// Where J and K stop: the listed requests, then the items on open shelves
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stop {
    Request(String),
    Item(ThreadId),
}

impl AppState {
    /// The request keys act on, unless the focus is on a shelf's item or the
    /// right sidebar follows one.
    pub fn focused_request(self, on: &Focused) -> Option<Request> {
        if !self.attends() {
            return None;
        }
        let selected = self.attention.selected_request();
        let Some(id) = &on.request else {
            return selected.filter(|_| on.item.is_none() && *self.attention.leads.peek());
        };
        let requests = self.attention.requests.read();
        requests.iter().find(|request| request.id == *id).cloned()
    }

    /// Moves to the next or previous request, and past the last one to the
    /// items on open shelves, which `shelved` lists.
    pub fn step_request(self, on: &Focused, shelved: Vec<ThreadId>, forward: bool) {
        let current = self
            .focused_request(on)
            .map(|request| Stop::Request(request.id))
            .or_else(|| on.item.clone().or_else(|| self.active()).map(Stop::Item));
        let stops = self
            .attention
            .shown
            .read()
            .iter()
            .map(|request| Stop::Request(request.id.clone()))
            .chain(shelved.into_iter().map(Stop::Item))
            .collect::<Vec<_>>();
        match step_row(&stops, current.as_ref(), forward) {
            Some(Stop::Request(id)) => {
                self.select_request(id);
                self.focus_request(id, on);
            }
            Some(Stop::Item(id)) => focus(item_row_id(id)),
            None => {}
        }
    }

    /// Runs `command` on `request`, or returns `false` when it is for the
    /// whole work item.
    pub fn run_on_request(self, command: Command, request: &Request, on: &Focused) -> bool {
        let Some(source) = request.source() else {
            return true;
        };
        self.select_request(&request.id);
        match command {
            Command::ToggleItem if on.place == Place::Reading => self.leave_request(),
            Command::ToggleItem => {
                focus(reading::PANE_ID.to_owned());
                self.read_request(&request.id);
            }
            Command::NextTab => self.step_related(request, on, true),
            Command::PreviousTab => self.step_related(request, on, false),
            Command::TabDone if request.kind.ends_with_source() => {
                self.done_with(
                    source.context.key(),
                    format!("Done: {}", request.summary()),
                    view::source_returns(&source.context),
                );
            }
            Command::TabDone => {}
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
                self.read_request(&request.id);
                self.toggle_snooze_menu(format!("snooze-detail-{}", request.thread.id));
            }
            _ => return false,
        }
        true
    }

    /// Focuses the row of the request `id` a key just selected, or the request
    /// itself when the focus was there. While a narrow window hides the list,
    /// focusing the row does nothing and the focus stays on the request.
    fn focus_request(self, id: &str, on: &Focused) {
        let inside = on.place == Place::Reading;
        if inside || *self.attention.reading.peek() {
            focus(reading::PANE_ID.to_owned());
        }
        if !inside {
            focus(row_id(id));
        }
    }

    /// Selects the next or previous request of the same work item, around
    /// the ends.
    fn step_related(self, request: &Request, on: &Focused, forward: bool) {
        let requests = self.attention.requests.read();
        let related = requests
            .iter()
            .filter(|other| other.thread.id == request.thread.id)
            .map(|other| other.id.clone())
            .collect::<Vec<_>>();
        drop(requests);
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
            self.focus_request(id, on);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        attention::tests::{ELZA, HOLDS},
        tests::{Screen, fixture_threads},
    };
    use claims::{assert_none, assert_some, assert_some_eq};
    use std::collections::HashSet;

    #[test]
    fn keys_step_through_requests_and_past_them_to_open_shelves() {
        let mut screen = Screen::start(fixture_threads());
        let shown = screen.shown();
        let nowhere = Focused::default();
        assert_some_eq!(screen.selected(), shown[0].as_str());

        screen.press(Command::NextItem, &nowhere);
        assert_some_eq!(screen.selected(), shown[1].as_str());
        let on_third = Focused {
            item: Some(screen.id(HOLDS)),
            request: Some(screen.request(&shown[2])),
            place: Place::Row,
            ..Focused::default()
        };
        screen.press(Command::PreviousItem, &on_third);
        assert_some_eq!(screen.selected(), shown[1].as_str());

        for _ in 0..shown.len() + 3 {
            screen.press(Command::NextItem, &nowhere);
        }
        assert_some_eq!(screen.selected(), shown[shown.len() - 1].as_str());
    }

    #[test]
    fn tab_keys_go_around_the_requests_of_one_item() {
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
    fn open_moves_to_the_request_and_back_to_the_list() {
        let mut screen = Screen::start(fixture_threads());
        let html = screen.press(Command::ToggleItem, &Focused::default());
        assert!(html.contains("Back to list"), "{html}");

        let inside = Focused {
            request: screen.state.attention.selected.peek().clone(),
            place: Place::Reading,
            ..Focused::default()
        };
        let html = screen.press(Command::ToggleItem, &inside);
        assert!(!html.contains("Back to list"), "{html}");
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
    }

    #[test]
    fn snoozing_from_the_list_opens_the_menu_beside_the_request() {
        let mut screen = Screen::start(fixture_threads());
        screen.select(ELZA);
        let html = screen.press(Command::Snooze, &Focused::default());
        let menu = format!("snooze-detail-{}", screen.id(HOLDS));
        assert_some_eq!(screen.state.snooze_menu.peek().as_ref(), &menu);
        assert!(html.contains(&format!(r#"id="{menu}-0""#)), "{html}");
    }
}
