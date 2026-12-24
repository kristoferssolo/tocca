//! Which request is selected, and how it holds while the list changes around
//! it.

use crate::{
    domain::{Thread, ThreadId},
    ui::{
        AppState,
        attention::{
            reading,
            requests::{self, Request},
        },
        navigator::RailView,
        send_eval, shortcuts,
        view::Section,
    },
};
use dioxus::prelude::*;
use std::sync::Arc;

/// Focuses the second element once the first request, whose id it receives
/// first, has left. Focus that is anywhere else stays there, and so does the
/// page while a menu or dialog is open.
const FOCUS_IF_LOST_SCRIPT: &str = "const [gone, next] = await dioxus.recv(); \
    const check = (tries) => { const active = document.activeElement; \
    if (active !== null && active !== document.body) { \
    if (tries > 0 && active.closest('[data-request]')?.dataset.request === gone) requestAnimationFrame(() => check(tries - 1)); \
    return; } \
    if (document.querySelector('[role=menu], [role=dialog]') !== null) return; \
    const element = document.getElementById(next); \
    if (element) element.focus({ preventScroll: true }); \
    else if (tries > 0) requestAnimationFrame(() => check(tries - 1)); }; \
    requestAnimationFrame(() => check(10)); return true;";

/// The row of request `id`
pub fn row_id(id: &str) -> String {
    format!("request-{id}")
}

/// The request the user chose, and the list it was chosen from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    id: Option<String>,
    order: Vec<String>,
}

impl Choice {
    fn new(id: Option<String>, shown: &[Request]) -> Self {
        Self {
            id,
            order: shown.iter().map(|request| request.id.clone()).collect(),
        }
    }

    /// The request to show among `shown`: the chosen one, or once it is gone
    /// the one that followed it, else the one before it. A choice that never
    /// was, or a list without any of these, falls back to the first.
    #[must_use]
    pub fn resolve(&self, shown: &[Request]) -> Option<String> {
        let exists = |id: &&String| shown.iter().any(|request| request.id == **id);
        let chosen = self.id.as_ref()?;
        if exists(&chosen) {
            return Some(chosen.clone());
        }
        let at = self.order.iter().position(|id| id == chosen)?;
        let (before, after) = self.order.split_at_checked(at)?;
        after
            .iter()
            .find(exists)
            .or_else(|| before.iter().rev().find(exists))
            .cloned()
    }

    fn resolve_or_first(&self, shown: &[Request]) -> Option<String> {
        self.resolve(shown)
            .or_else(|| shown.first().map(|request| request.id.clone()))
    }
}

/// The requests to list: all of them, or only those from unread sources and
/// the one the user is reading.
fn listed(requests: &[Request], unread_only: bool, choice: &Choice) -> Vec<Request> {
    requests
        .iter()
        .filter(|request| !unread_only || request.unread || choice.id.as_ref() == Some(&request.id))
        .cloned()
        .collect()
}

/// What Needs attention lists and shows
#[derive(Clone, Copy)]
pub struct AttentionState {
    /// Everything that needs the user
    pub requests: Memo<Vec<Request>>,
    /// The ones the list shows
    pub shown: Memo<Vec<Request>>,
    /// The id of the one beside the list
    pub selected: Memo<Option<String>>,
    choice: Signal<Choice>,
    /// A narrow window shows the request instead of the list
    pub reading: Signal<bool>,
    /// The right sidebar follows the selected request rather than an item
    /// open on a shelf
    pub leads: Signal<bool>,
}

pub fn use_attention_state(
    threads: Memo<Arc<[Arc<Thread>]>>,
    unread_only: Signal<bool>,
) -> AttentionState {
    let choice = use_signal(Choice::default);
    let requests = use_memo(move || requests::requests(&threads.read()));
    let shown = use_memo(move || listed(&requests.read(), unread_only(), &choice.read()));
    let selected = use_memo(move || choice.read().resolve_or_first(&shown.read()));
    AttentionState {
        requests,
        shown,
        selected,
        choice,
        reading: use_signal(|| false),
        leads: use_signal(|| true),
    }
}

impl AttentionState {
    /// The request beside the list
    pub fn selected_request(self) -> Option<Request> {
        let selected = self.selected.read();
        let shown = self.shown.read();
        shown
            .iter()
            .find(|request| Some(&request.id) == selected.as_ref())
            .cloned()
    }

    /// Keeps the selected request chosen, so the list can change around it.
    /// It reads the memos, as a peek misses a choice made since they last ran.
    fn keep_choice(mut self) {
        let kept = Choice::new(self.selected.read().clone(), &self.shown.read());
        if *self.choice.peek() != kept {
            self.choice.set(kept);
        }
    }
}

impl AppState {
    /// Needs attention is on screen. A search replaces it with its results.
    pub fn attends(self) -> bool {
        *self.section.read() == Section::Attention && self.active_query.read().is_none()
    }

    /// The item the user works in while Needs attention is on screen: the
    /// one open on a shelf that they turned to last, or else the selected
    /// request's. `shelved` is the former.
    pub fn attended(self, shelved: Option<ThreadId>) -> Option<ThreadId> {
        let shelved = shelved.filter(|_| !*self.attention.leads.read());
        shelved.or_else(|| {
            self.attention
                .selected_request()
                .map(|request| request.thread.id.clone())
        })
    }

    /// Shows request `id` beside the list, and its item in the right sidebar.
    pub fn select_request(self, id: &str) {
        let AttentionState {
            requests,
            shown,
            mut choice,
            mut leads,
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
        let before = self.active();
        choice.set(Choice::new(Some(id.to_owned()), &shown.read()));
        leads.set(true);
        if before != Some(thread) {
            self.show_rail(RailView::Details);
        }
    }

    /// Takes the right sidebar back from a shelf's item once the user works in
    /// request `id` again.
    pub fn turn_to_request(self, id: &str) {
        if !*self.attention.leads.peek() {
            self.select_request(id);
        }
    }

    /// Opens request `id`, which in a narrow window replaces the list.
    pub fn read_request(self, id: &str) {
        let mut reading = self.attention.reading;
        self.select_request(id);
        reading.set(true);
        // Only the narrow window has this button, so a wide one keeps the
        // focus on the row.
        shortcuts::focus(reading::BACK_ID.to_owned());
    }

    /// Goes back to the list in a narrow window.
    pub fn leave_request(self) {
        let mut reading = self.attention.reading;
        reading.set(false);
        if let Some(selected) = self.attention.selected.read().as_deref() {
            shortcuts::focus(row_id(selected));
        }
    }

    /// Turns the right sidebar from the selected request to item `id`, which
    /// the user opened on a shelf. The shelf may have opened just now, so this
    /// reads what is visible; a peek could miss it.
    pub fn turn_to_shelf(self, id: &ThreadId) {
        let mut leads = self.attention.leads;
        if !*leads.peek() || !self.visible.read().contains(id) {
            return;
        }
        let before = self.active();
        leads.set(false);
        if before.as_ref() != Some(id) {
            self.show_rail(RailView::Details);
        }
    }

    /// Lets the selected request keep its place when the unread filter
    /// changes, unless the filter is there to hide it.
    pub fn refilter_requests(self) {
        let read = self
            .attention
            .selected_request()
            .is_some_and(|request| !request.unread);
        let mut choice = self.attention.choice;
        if read && !*self.unread_only.peek() {
            choice.set(Choice::default());
        } else {
            self.attention.keep_choice();
        }
    }

    /// Whether Needs attention is on screen right now, without subscribing.
    fn attends_now(self) -> bool {
        *self.section.peek() == Section::Attention
            && self
                .query
                .peek()
                .as_deref()
                .is_none_or(|query| query.trim().is_empty())
    }

    /// Prepares and reconciles Needs attention selection around an inbox
    /// update. Once the selected request is gone its neighbor takes over, with
    /// the keyboard focus if it was there, and a narrow window goes back to
    /// the list.
    pub fn on_inbox_update(self, apply: impl FnOnce()) {
        if !self.attends_now() {
            apply();
            return;
        }
        self.attention.keep_choice();
        let choice = self.attention.choice.peek().clone();
        apply();
        let Some(selected) = choice.id.as_ref() else {
            return;
        };
        // Propagate the memo chain (inbox -> threads -> requests -> shown -> selected)
        // in order so each memo recomputes once and caches the result for render.
        let _ = self.threads.read();
        if self
            .attention
            .requests
            .read()
            .iter()
            .any(|request| request.id == *selected)
        {
            return;
        }
        let mut reading = self.attention.reading;
        if *reading.peek() {
            reading.set(false);
        }
        let _ = self.attention.shown.read();
        if let Some(next) = self.attention.selected.read().as_deref() {
            send_eval(FOCUS_IF_LOST_SCRIPT, (selected.clone(), row_id(next)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{Context, Turn},
        ui::{
            attention::tests::{ELZA, HOLDS, RIHARDS, marked_unread},
            tests::{Screen, details_of, fixture_threads},
            view::Shelf,
        },
    };
    use claims::{assert_some, assert_some_eq};
    use rstest::rstest;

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

    fn choice(id: &str, order: &[&str]) -> Choice {
        Choice {
            id: Some(id.to_owned()),
            order: order.iter().map(|id| (*id).to_owned()).collect(),
        }
    }

    fn named(ids: &[&str]) -> Vec<Request> {
        let threads = fixture_threads()
            .into_iter()
            .map(Arc::new)
            .collect::<Vec<_>>();
        let any = assert_some!(requests::requests(&threads).into_iter().next());
        ids.iter()
            .map(|id| Request {
                id: (*id).to_owned(),
                ..any.clone()
            })
            .collect()
    }

    #[rstest]
    #[case::kept_wherever_it_moves("b", &["c", "b", "a"], Some("b"))]
    #[case::gone_hands_over_to_the_next("b", &["a", "c"], Some("c"))]
    #[case::gone_with_the_next("b", &["a", "d"], Some("d"))]
    #[case::last_hands_over_to_the_one_before("d", &["a", "b", "c"], Some("c"))]
    #[case::a_new_list("b", &["x"], None)]
    fn the_choice_survives_changes_to_the_list(
        #[case] chosen: &str,
        #[case] shown: &[&str],
        #[case] expected: Option<&str>,
    ) {
        let choice = choice(chosen, &["a", "b", "c", "d"]);
        assert_eq!(choice.resolve(&named(shown)).as_deref(), expected);
    }

    #[test]
    fn a_finished_request_hands_over_to_its_neighbor_and_leaves_the_ticket() {
        let mut screen = Screen::start(fixture_threads());
        screen.select(ELZA);
        let at = assert_some!(screen.shown().iter().position(|shown| shown == ELZA));
        let next = assert_some!(screen.shown().get(at + 1).cloned());
        let before = screen.shown().len();

        screen.sync(fixture_threads());
        assert_some_eq!(screen.selected(), ELZA);
        assert!(*screen.state.attention.reading.peek());

        screen.sync(elza_answered());
        assert_eq!(screen.shown().len(), before - 1);
        assert!(screen.shown().contains(&RIHARDS.to_owned()));
        assert_some_eq!(screen.selected(), next.as_str());
        assert!(
            !*screen.state.attention.reading.peek(),
            "a narrow window goes back to the list"
        );

        screen.sync(fixture_threads());
        assert_some_eq!(screen.selected(), next.as_str(), "it does not jump back");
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

    #[test]
    fn the_unread_filter_keeps_what_the_user_reads() {
        let unread = marked_unread(fixture_threads(), HOLDS);
        let mut screen = Screen::start(unread);
        screen.select("Fix checks on #217");
        screen.after(AppState::toggle_unread_only);
        assert!(!screen.shown().contains(&"Fix checks on #217".to_owned()));
        assert!(screen.shown().contains(&ELZA.to_owned()));

        screen.select(ELZA);
        let html = screen.sync(fixture_threads());
        assert_eq!(screen.shown(), [ELZA], "{html}");

        let html = screen.after(AppState::toggle_unread_only);
        assert_some_eq!(screen.selected(), ELZA);
        assert!(html.contains(RIHARDS));
    }

    #[test]
    fn a_shelf_item_and_the_selection_take_turns_in_the_right_sidebar() {
        let mut screen = Screen::start(fixture_threads());
        screen.select(ELZA);
        screen.after(|state| state.set_shelf(Shelf::Waiting, true));
        let shelved = screen.id("Bulk export endpoint");

        let html = screen.after(|state| state.toggle(&shelved));
        assert!(html.contains(&details_of("Bulk export endpoint")), "{html}");
        let html = screen.select(RIHARDS);
        assert!(html.contains(&details_of(HOLDS)), "{html}");

        screen.after(|state| state.activate(shelved));
        assert!(!*screen.state.attention.leads.peek());
        let id = screen.request(RIHARDS);
        let html = screen.after(|state| state.turn_to_request(&id));
        assert!(html.contains(&details_of(HOLDS)), "{html}");
    }

    #[test]
    fn showing_an_item_on_a_closed_shelf_takes_over_from_the_selection() {
        let mut screen = Screen::start(fixture_threads());
        screen.select(ELZA);
        let waiting = screen.id("Bulk export endpoint");
        let html = screen.after(|state| state.go_to(&waiting, None));
        assert_eq!(screen.active(), Some(waiting));
        assert!(html.contains(&details_of("Bulk export endpoint")), "{html}");
    }
}
