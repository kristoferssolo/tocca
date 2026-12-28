//! Navigation, expansion, focus, sidebar panels, tabs, shelves, search, pins, and context menus.

use crate::{
    domain::{Thread, ThreadId},
    ui::{
        PANELS_KEY, PINS_KEY, SHELVES_KEY, TAB_ORDER_KEY,
        attention::selection::row_id,
        navigator::{self, RailView, Side},
        reveal, save_storage, shortcuts,
        sidebars::LISTS_ID,
        state::{AppState, Menu},
        view::{SearchQuery, Section, Shelf, tab_key},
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

    /// Shows item `id` with all its sources and makes it the one the user
    /// works in: in the main pane, or expanded in the list on show there.
    pub(in crate::ui) fn open(mut self, id: ThreadId) {
        if self.attends_now() {
            self.open_whole(&id);
            return;
        }
        if !self.expanded.peek().contains(&id) {
            self.expanded.write().insert(id.clone());
        }
        self.activate(id);
    }

    /// Makes the expanded item `id` the one the user works in, which turns
    /// the right sidebar to its details when it was another one.
    pub(in crate::ui) fn activate(mut self, id: ThreadId) {
        if self.attends_now() || !self.expanded.peek().contains(&id) {
            return;
        }
        let listed = self.listed.peek();
        let shown = |open: &ThreadId| listed.contains(open);
        if self.focus.peek().activates(&id, shown) {
            self.focus.write().activate(id, shown);
        }
    }

    /// The item the user works in: the one the main pane shows, or in a list
    /// there the most recent expanded one. Reading it subscribes to both.
    pub(in crate::ui) fn active(self) -> Option<ThreadId> {
        if self.attends() {
            return self.attended();
        }
        let listed = self.listed.read();
        self.focus.read().active(|id| listed.contains(id)).cloned()
    }

    pub(in crate::ui) fn show_rail(mut self, view: RailView) {
        self.focus.write().show(view);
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

    /// Whether the outline lists `thread` now
    fn lists(self, thread: &Thread) -> bool {
        self.listed.peek().contains(&thread.id)
    }

    /// Shows item `id` open on the tab of the context with key `tab`, or the
    /// tab it shows, and makes it the one the user works in. A list in the
    /// main pane keeps its section and search while it has the item, so drafts
    /// in it stay; otherwise the item takes the whole pane, and its shelf opens
    /// in the sidebar. Nothing is sent anywhere.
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
        if let Some(tab) = tab {
            self.choose_tab(id.clone(), tab_key(&thread, tab));
        }
        self.close_drawer();
        if self.lists(&thread) {
            self.open(id.clone());
            reveal(format!("item-{id}"));
            return;
        }
        if let Some(shelf) = Shelf::of(thread.state) {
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
        self.open_whole(id);
        reveal(row_id(id));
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

    /// Unfolds or folds the other lists in the left sidebar and remembers it,
    /// once the sidebars load. Unfolded lists scroll into view.
    pub(in crate::ui) fn toggle_lists(mut self) {
        let Some(mut panels) = *self.panels.peek() else {
            return;
        };
        panels.lists = !panels.lists;
        self.panels.set(Some(panels));
        save_storage(PANELS_KEY, panels);
        if panels.lists {
            reveal(LISTS_ID.to_owned());
        }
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

    /// Opens or closes shelf `which` for its key. A sidebar out of sight comes
    /// up first, beside the outline in a `wide` window and over it in a narrow
    /// one, and then the shelf only opens.
    pub(in crate::ui) fn show_shelf(mut self, which: Shelf, wide: bool) {
        let side = Side::Left;
        let hidden = if wide {
            // The right sidebar's drawer would dim this one.
            self.close_drawer();
            !self.panels.peek().unwrap_or_default().left
        } else {
            *self.drawer.peek() != Some(side)
        };
        if !hidden {
            self.press_shelf(which);
            return;
        }
        if wide {
            self.toggle_panel(side);
        } else {
            self.drawer.set(Some(side));
            shortcuts::focus(side.closer_id().to_owned());
        }
        if self.shelf_open(which) {
            self.set_shelf(which, true);
        } else {
            self.press_shelf(which);
        }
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

    /// Opens or closes shelf `which`. Settled opens at its first page; it
    /// keeps its rows while it closes, as they still show until it has.
    pub(in crate::ui) fn press_shelf(mut self, which: Shelf) {
        if which == Shelf::Settled && !self.shelf_open(which) {
            self.settled_shown.set(navigator::SETTLED_FIRST);
        }
        self.toggle_shelf(which);
    }

    /// Opens or closes shelf `which` and remembers which are open. An opened
    /// shelf scrolls into view. Does nothing until the open shelves load, so
    /// an early click cannot drop the ones saved.
    pub(in crate::ui) fn set_shelf(self, which: Shelf, open: bool) {
        if self.store_shelf(which, open) && open {
            reveal(format!("shelf-{}", which.key()));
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
