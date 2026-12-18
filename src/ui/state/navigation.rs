//! Navigation, expansion, focus, sidebar panels, tabs, shelves, search, pins, and context menus.

use crate::{
    domain::{Thread, ThreadId},
    ui::{
        PANELS_KEY, PINS_KEY, SHELVES_KEY, TAB_ORDER_KEY,
        navigator::{self, RailView, Side},
        reveal, save_storage, shortcuts,
        state::{AppState, Menu},
        view::{SearchQuery, Section, Shelf},
    },
};
use dioxus::prelude::*;

impl AppState {
    /// Expands or collapses an item. An expanded item becomes the one the
    /// user works in.
    pub(in crate::ui) fn toggle(mut self, id: &ThreadId) {
        let closed = {
            let mut expanded = self.expanded.write();
            expanded.remove(id) || !expanded.insert(id.clone())
        };
        if closed {
            self.focus.write().close(id);
            if self.held.peek().contains(id) {
                self.held.write().remove(id);
            }
        } else {
            self.activate(id.clone());
        }
    }

    /// Expands item `id` and makes it the one the user works in.
    pub(in crate::ui) fn open(mut self, id: ThreadId) {
        if !self.expanded.peek().contains(&id) {
            self.expanded.write().insert(id.clone());
        }
        self.activate(id);
    }

    /// Makes the expanded item `id` the one the user works in, which turns
    /// the right sidebar to its details when it was another one.
    pub(in crate::ui) fn activate(mut self, id: ThreadId) {
        if !self.expanded.peek().contains(&id) {
            return;
        }
        if self.attends() {
            self.turn_to_shelf(&id);
        }
        let visible = self.visible.peek();
        let shown = |open: &ThreadId| visible.contains(open);
        if self.focus.peek().activates(&id, shown) {
            self.focus.write().activate(id, shown);
        }
    }

    /// The item the user works in: the most recent expanded one on screen, or
    /// the selected request's. Reading it subscribes to what the screen shows.
    pub(in crate::ui) fn active(self) -> Option<ThreadId> {
        let visible = self.visible.read();
        let expanded = self.focus.read().active(|id| visible.contains(id)).cloned();
        if self.attends() {
            self.attended(expanded)
        } else {
            expanded
        }
    }

    pub(in crate::ui) fn show_rail(mut self, view: RailView) {
        self.focus.write().show(view);
    }

    /// Keeps the expanded item `id` in an unread list after it is read.
    pub(super) fn hold(mut self, id: ThreadId) {
        if self.expanded.peek().contains(&id) && !self.held.peek().contains(&id) {
            self.held.write().insert(id);
        }
    }

    fn release_held(mut self) {
        if !self.held.peek().is_empty() {
            self.held.write().clear();
        }
    }

    pub(in crate::ui) fn toggle_unread_only(mut self) {
        self.release_held();
        self.refilter_requests();
        self.unread_only.toggle();
    }

    /// Whether the outline lists `thread` now, before the shelves.
    fn lists(self, thread: &Thread) -> bool {
        self.listed.peek().contains(&thread.id)
    }

    /// Shows item `id` open on tab `tab`, or the tab it shows, and makes it
    /// the one the user works in. The outline keeps its section and search
    /// while they list the item, so drafts in it stay; otherwise it moves to
    /// the item's section or opens its shelf. Nothing is sent anywhere.
    pub(in crate::ui) fn go_to(mut self, id: &ThreadId, tab: Option<String>) {
        let thread = self
            .inbox
            .peek()
            .threads
            .iter()
            .find(|thread| thread.id == *id)
            .cloned();
        let Some(thread) = thread else {
            return;
        };
        let route = navigator::route(
            &thread,
            self.lists(&thread),
            *self.section.peek(),
            self.query.peek().is_some(),
            *self.unread_only.peek(),
        );
        if route.close_search {
            self.set_query(None);
        }
        if let Some(section) = route.section {
            self.show(section);
        }
        if route.show_read {
            self.toggle_unread_only();
        }
        if let Some(shelf) = route.shelf {
            self.store_shelf(shelf, true);
        }
        // Settled lists a page at a time; list as many pages as reach it
        let settled_at = self
            .groups
            .peek()
            .settled
            .iter()
            .position(|settled| settled.id == *id);
        if let Some(index) = settled_at {
            let needed = navigator::settled_shown_for(index);
            if *self.settled_shown.peek() < needed {
                self.settled_shown.set(needed);
            }
        }
        if let Some(tab) = tab {
            self.choose_tab(id.clone(), tab);
        }
        self.open(id.clone());
        self.close_drawer();
        reveal(format!("item-{id}"), "nearest");
    }

    /// Pins or unpins item `id` and remembers the pins. Does nothing until
    /// the pins load, so an early click cannot drop the ones saved.
    pub(in crate::ui) fn toggle_pin(mut self, id: &ThreadId) {
        let stored: Vec<ThreadId> = {
            let mut pins = self.pins.write();
            let Some(pins) = pins.as_mut() else {
                return;
            };
            if let Some(index) = pins.iter().position(|pin| pin == id) {
                pins.remove(index);
            } else {
                pins.push(id.clone());
            }
            pins.clone()
        };
        save_storage(PINS_KEY, stored);
    }

    /// PR reviews is on screen. A search replaces it with its results.
    pub(in crate::ui) fn reviewing(self) -> bool {
        *self.section.read() == Section::Reviews && self.active_query.read().is_none()
    }

    /// Whether sidebar `side` shows beside the outline in a wide window. PR
    /// reviews hides the right sidebar by default, separate from the saved
    /// preference elsewhere.
    pub(in crate::ui) fn panel_shown(self, side: Side) -> bool {
        if side == Side::Right && self.reviewing() {
            return (self.review_rail)();
        }
        let panels = self.panels.read().unwrap_or_default();
        match side {
            Side::Left => panels.left,
            Side::Right => panels.right,
        }
    }

    /// Shows or hides the sidebar `side` beside the outline and remembers
    /// it. In PR reviews, the right sidebar toggles for the session without
    /// changing the saved preference elsewhere. Otherwise does nothing until
    /// the sidebars load.
    pub(in crate::ui) fn toggle_panel(mut self, side: Side) {
        if side == Side::Right && self.reviewing() {
            self.review_rail.toggle();
            return;
        }
        let Some(mut panels) = *self.panels.peek() else {
            return;
        };
        match side {
            Side::Left => panels.left = !panels.left,
            Side::Right => panels.right = !panels.right,
        }
        self.panels.set(Some(panels));
        save_storage(PANELS_KEY, panels);
    }

    /// Opens the sidebar `side` over the outline in a narrow window, or
    /// closes it when it is open.
    pub(in crate::ui) fn toggle_drawer(mut self, side: Side) {
        let open = *self.drawer.peek() == Some(side);
        self.drawer.set((!open).then_some(side));
    }

    /// Shows or hides the sidebar `side`: beside the outline in a `wide`
    /// window, and over it in a narrow one.
    pub(in crate::ui) fn press_panel(self, side: Side, wide: bool) {
        if wide {
            self.toggle_panel(side);
            return;
        }
        self.toggle_drawer(side);
        let open = *self.drawer.peek() == Some(side);
        shortcuts::focus(
            if open {
                side.closer_id()
            } else {
                side.opener_id()
            }
            .to_owned(),
        );
    }

    pub(in crate::ui) fn close_drawer(mut self) {
        if self.drawer.peek().is_some() {
            self.drawer.set(None);
        }
    }

    pub(in crate::ui) fn choose_tab(mut self, id: ThreadId, tab: String) {
        self.tabs.write().insert(id, tab);
    }

    /// Saves `order` as the tab order of item `id`.
    pub(in crate::ui) fn order_tabs(mut self, id: ThreadId, order: Vec<String>) {
        self.tab_orders.write().insert(id, order);
        let orders = self.tab_orders.peek().clone();
        save_storage(TAB_ORDER_KEY, orders);
    }

    /// Shows `section` and closes the search.
    pub(in crate::ui) fn show(mut self, section: Section) {
        if *self.section.peek() != section {
            self.release_held();
            self.section.set(section);
        }
        if self.query.peek().is_some() {
            self.set_query(None);
        }
    }

    pub(in crate::ui) fn shelf_open(self, which: Shelf) -> bool {
        self.shelves
            .peek()
            .as_ref()
            .is_some_and(|shelves| shelves.contains(&which))
    }

    pub(in crate::ui) fn toggle_shelf(self, which: Shelf) {
        self.set_shelf(which, !self.shelf_open(which));
    }

    /// Opens or closes shelf `which` from the bar. Search results list every
    /// section, so during a search it closes the search and opens the shelf.
    pub(in crate::ui) fn press_shelf(mut self, which: Shelf) {
        if self.query.peek().is_some() {
            self.toggle_search();
            self.set_shelf(which, true);
            return;
        }
        if which == Shelf::Settled && self.shelf_open(which) {
            self.settled_shown.set(navigator::SETTLED_FIRST);
        }
        self.toggle_shelf(which);
    }

    /// Opens or closes shelf `which` and remembers which are open. An opened
    /// shelf scrolls into view. Does nothing until the open shelves load, so
    /// an early click cannot drop the ones saved.
    pub(in crate::ui) fn set_shelf(self, which: Shelf, open: bool) {
        if self.store_shelf(which, open) && open {
            reveal(format!("shelf-{}", which.key()), "start");
        }
    }

    /// Opens or closes shelf `which` and remembers which are open, once the
    /// open shelves have loaded; returns whether they had.
    fn store_shelf(mut self, which: Shelf, open: bool) -> bool {
        if self.shelves.peek().is_none() {
            return false;
        }
        let stored = {
            let mut shelves = self.shelves.write();
            let shelves = shelves.get_or_insert_default();
            if open {
                shelves.insert(which);
            } else {
                shelves.remove(&which);
            }
            Shelf::ALL
                .into_iter()
                .filter(|shelf| shelves.contains(shelf))
                .collect::<Vec<_>>()
        };
        save_storage(SHELVES_KEY, stored);
        true
    }

    pub(in crate::ui) fn toggle_search(self) {
        let open = self.query.peek().is_some();
        self.set_query((!open).then(String::new));
    }

    /// Opens the search with `query`, or closes it with `None`. A change to
    /// what it finds moves away from an unread list, which then lets go of
    /// the items read while open.
    pub(in crate::ui) fn set_query(mut self, query: Option<String>) {
        let finds = |query: Option<&str>| query.and_then(SearchQuery::new);
        if finds(self.query.peek().as_deref()) != finds(query.as_deref()) {
            self.release_held();
        }
        self.query.set(query);
    }

    /// Opens the right-click menu at `(x, y)` for the contexts `contexts`
    pub(in crate::ui) fn open_menu(mut self, x: f64, y: f64, contexts: Vec<String>, unread: bool) {
        if contexts.is_empty() {
            return;
        }
        self.menu.set(Some(Menu {
            x,
            y,
            contexts,
            unread,
        }));
    }

    pub(in crate::ui) fn close_menu(mut self) {
        if self.menu.peek().is_some() {
            self.menu.set(None);
        }
    }
}
