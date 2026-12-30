//! Performs the action a key asked for. An item's action applies to the item
//! that has the keyboard focus, or else to the one the user works in, as the
//! right sidebar shows it, and only where its button would be offered.

use crate::{
    domain::{Thread, ThreadId, ThreadState},
    ui::{
        AppState,
        attention::{pane::PANE_ID, selection::row_id as side_row_id},
        detail::composer_id,
        navigator::Side,
        outline::{SEARCH_ID, is_marked, row_id, tab_id},
        reveal, send_eval,
        settings::Page,
        shortcuts::{Command, focus},
        sidebars::SEARCH_FIELD_ID,
        view::{self, Section, Shelf, Tab},
    },
};
use dioxus::prelude::*;
use serde::Deserialize;
use std::sync::Arc;

/// Opens the web page whose address it receives. The desktop webview hands
/// the address to the browser instead of leaving the app.
const OPEN_SCRIPT: &str = if cfg!(feature = "desktop") {
    "const url = await dioxus.recv(); if (/^https?:/.test(url)) window.location.href = url; return true;"
} else {
    "const url = await dioxus.recv(); if (/^https?:/.test(url)) window.open(url, '_blank', 'noopener'); return true;"
};

/// What has the keyboard focus, where an action depends on it
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Place {
    /// An item's row
    Row,
    /// One of an item's side tabs
    Tab,
    /// An item's row in the left sidebar
    Side,
    /// A step's row under its item there
    Step,
    /// The step or item in the main pane
    Pane,
    #[default]
    Elsewhere,
}

impl Place {
    /// The list of work in the left sidebar
    const fn in_sidebar(self) -> bool {
        matches!(self, Self::Side | Self::Step)
    }
}

/// The sidebars the window has room for beside the main pane
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct Fits {
    pub left: bool,
    pub right: bool,
}

/// Where the user was when they pressed the key
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Focused {
    /// The item with the keyboard focus, on its row or inside it
    pub item: Option<ThreadId>,
    /// The step with the keyboard focus, by its id
    pub request: Option<String>,
    /// The source whose own sidebar row has the keyboard focus, by its key
    pub source: Option<String>,
    pub place: Place,
    pub fits: Fits,
}

impl AppState {
    pub fn run(self, command: Command, on: &Focused) {
        match command {
            _ if self.has_popup() => return,
            Command::Settings => return self.settings.show(None),
            Command::Keybindings => return self.settings.show(Some(Page::Keybindings)),
            _ if *self.settings.open.peek() || self.settings.busy() => return,
            Command::LeftSidebar => return self.press_panel(Side::Left, on.fits.left),
            Command::RightSidebar => return self.press_panel(Side::Right, on.fits.right),
            // These show in the sidebar, so its drawer stays open.
            Command::Waiting => return self.show_shelf(Shelf::Waiting, on.fits.left),
            Command::Snoozed => return self.show_shelf(Shelf::Snoozed, on.fits.left),
            Command::Settled => return self.show_shelf(Shelf::Settled, on.fits.left),
            _ => self.close_drawer(),
        }
        match command {
            Command::NextItem => self.step_item(on, true),
            Command::PreviousItem => self.step_item(on, false),
            Command::Attention => self.show(Section::Attention),
            Command::MyWork => self.show(Section::Inbox),
            Command::Todo => self.show(Section::Todo),
            Command::Unread => self.show(Section::Unread),
            Command::Reviews => self.show(Section::Reviews),
            Command::MyPrs => self.show(Section::MyPrs),
            Command::Search => {
                let panels = self.panels.peek().unwrap_or_default();
                if on.fits.left && panels.left {
                    return focus(SEARCH_FIELD_ID.to_owned());
                }
                if self.query.peek().is_none() {
                    self.set_query(Some(String::new()));
                }
                focus(SEARCH_ID.to_owned());
            }
            Command::NewNote => {
                let mut composing = self.composing;
                composing.set(true);
                focus(composer_id(None));
            }
            Command::UnreadOnly => self.toggle_unread_only(),
            Command::MarkAllRead => self.mark_all_read(),
            Command::Undo => self.undo(),
            Command::Refresh => self.refresh(),
            Command::DraftStandup => self.draft_standup(),
            Command::SaveStandup => self.save_standup(),
            Command::CopyStandup => self.copy_standup(),
            Command::RedraftStandup => self.redraft_open_standup(),
            Command::CloseStandup => self.close_standup(),
            Command::ToggleItem
            | Command::NextTab
            | Command::PreviousTab
            | Command::Start
            | Command::Settle
            | Command::Snooze
            | Command::Wait
            | Command::Reopen
            | Command::Pin
            | Command::ToggleRead
            | Command::TabDone
            | Command::OpenInBrowser
            | Command::AddNote => self.run_on_item(command, on),
            // The match above has already run these.
            Command::LeftSidebar
            | Command::RightSidebar
            | Command::Waiting
            | Command::Snoozed
            | Command::Settled
            | Command::Settings
            | Command::Keybindings => {}
        }
    }

    /// A menu or a dialog is open.
    fn has_popup(self) -> bool {
        self.menu.peek().is_some()
            || self.snooze_menu.peek().is_some()
            || self.custom_snooze.peek().is_some()
    }

    /// The items of the outline in the order they show
    fn rows(self) -> Vec<ThreadId> {
        self.outline_threads
            .peek()
            .iter()
            .map(|thread| thread.id.clone())
            .collect()
    }

    fn step_item(self, on: &Focused, forward: bool) {
        if on.place.in_sidebar() || self.attends() {
            self.step_side(on, forward);
            return;
        }
        let active = self.active();
        let rows = self.rows();
        if let Some(next) = step_row(&rows, on.item.as_ref().or(active.as_ref()), forward) {
            focus(row_id(next));
        }
    }

    fn run_on_item(mut self, command: Command, on: &Focused) {
        // The sidebar's own row shows in the main pane before a key acts on
        // it, so what the key opens has a place there.
        if on.place.in_sidebar()
            && let Some(id) = &on.item
        {
            // From a source's row the tab keys go on from the tab on show.
            let steps_tab = matches!(command, Command::NextTab | Command::PreviousTab);
            match &on.source {
                Some(_) if steps_tab && self.is_expanded(id) => {}
                Some(source) => self.go_to(id, Some(source.clone())),
                None => self.select_item(id),
            }
        }
        if let Some(request) = self.focused_request(on)
            && self.run_on_request(command, &request, on)
        {
            return;
        }
        let Some(id) = on.item.clone().or_else(|| self.active()) else {
            return;
        };
        let thread = self
            .threads
            .peek()
            .iter()
            .find(|thread| thread.id == id)
            .cloned();
        let Some(thread) = thread else {
            return;
        };
        // An item that leaves the outline under the keyboard hands the focus
        // to the next. The sidebar does so with every inbox update.
        let attends = self.attends();
        let leaves = matches!(
            command,
            Command::Start | Command::Settle | Command::Snooze | Command::Wait | Command::Reopen
        );
        let next = on
            .item
            .as_ref()
            .filter(|_| leaves && !attends)
            .and_then(|id| neighbor(&self.rows(), id).cloned());
        self.shortcuts
            .successor
            .set(next.map(|next| (id.clone(), next)));
        let marked = is_marked(thread.state);
        let waiting = thread.state == ThreadState::Waiting;
        match command {
            Command::ToggleItem if attends => focus(if on.place == Place::Pane {
                side_row_id(&id)
            } else {
                PANE_ID.to_owned()
            }),
            Command::ToggleItem => {
                self.toggle(&id);
                focus(row_id(&id));
            }
            Command::NextTab => self.step_tab(&thread, true, on.place == Place::Tab),
            Command::PreviousTab => self.step_tab(&thread, false, on.place == Place::Tab),
            Command::Start if view::start_kind(&thread).is_some() => self.start(id),
            Command::Settle if !marked => self.settle(id),
            Command::Snooze if !marked => self.press_snooze(&thread, on.place == Place::Row),
            Command::Wait if !marked && !waiting => self.wait(id, None),
            Command::Reopen if marked || thread.waiting.is_some() => self.reopen(id),
            Command::Pin => self.toggle_pin(&id),
            Command::ToggleRead => {
                self.toggle_read(&thread, on.place == Place::Tab || on.source.is_some());
            }
            Command::TabDone if self.is_expanded(&id) => {
                if let Some(tab) = self.shown_tab(&thread)
                    && let Some(quick) = tab.quick_done.filter(|quick| quick.clickable())
                {
                    self.set_status(tab.key, quick.sets());
                }
            }
            Command::OpenInBrowser => {
                let url = self.shown_tab(&thread).and_then(|tab| {
                    tab.contexts
                        .iter()
                        .filter_map(|&index| thread.contexts.get(index))
                        .find_map(|context| view::context_url(&context.context))
                        .map(ToOwned::to_owned)
                });
                if let Some(url) = url {
                    open_in_browser(url);
                }
            }
            Command::AddNote => {
                self.open(id.clone());
                focus(composer_id(Some(&id)));
            }
            _ => self.shortcuts.forget_successor(),
        }
    }

    /// Whether all of item `id` is on show
    fn is_expanded(self, id: &ThreadId) -> bool {
        if self.attends() {
            return self.opened_thread().is_some_and(|thread| thread.id == *id);
        }
        self.expanded.peek().contains(id)
    }

    /// The side tabs of `thread` as they show, and the open one's place
    fn shown_tabs(self, thread: &Thread) -> (Vec<Tab>, usize) {
        let orders = self.tab_orders.peek();
        let tabs = view::order_tabs(
            view::tabs(thread),
            orders.get(&thread.id).map(Vec::as_slice),
        );
        let chosen = self.tabs.peek();
        let open = view::active_tab(
            thread,
            &tabs,
            chosen.get(&thread.id).map(String::as_str),
            self.reviewing() && self.listed.peek().contains(&thread.id),
        );
        (tabs, open)
    }

    fn shown_tab(self, thread: &Thread) -> Option<Tab> {
        let (mut tabs, open) = self.shown_tabs(thread);
        (open < tabs.len()).then(|| tabs.swap_remove(open))
    }

    /// Opens the next or previous side tab of `thread`, around the ends. It
    /// only opens a closed item, which shows no tab yet.
    fn step_tab(self, thread: &Arc<Thread>, forward: bool, on_tab: bool) {
        if !self.is_expanded(&thread.id) {
            self.open(thread.id.clone());
            return;
        }
        let (tabs, open) = self.shown_tabs(thread);
        let target = if forward {
            tabs.get(open.saturating_add(1)).or_else(|| tabs.first())
        } else {
            open.checked_sub(1)
                .and_then(|index| tabs.get(index))
                .or_else(|| tabs.last())
        };
        let Some(target) = target else {
            return;
        };
        self.choose_tab(thread.id.clone(), target.key.clone());
        if on_tab {
            focus(tab_id(&thread.id, &target.key));
        }
    }

    /// Marks the focused side tab or source, or the whole item, read when it is
    /// unread, and unread otherwise.
    fn toggle_read(self, thread: &Thread, on_tab: bool) {
        let keys = if on_tab {
            self.shown_tab(thread)
                .map_or_default(|tab| tab.readable_keys())
        } else {
            view::readable_keys(thread, 0..thread.contexts.len())
        };
        self.toggle_read_of(thread, keys);
    }

    /// Marks the contexts `keys` of `thread` read when one is unread, and
    /// unread otherwise.
    pub fn toggle_read_of(self, thread: &Thread, keys: Vec<String>) {
        let seen = view::unread_activity([thread], |key| keys.iter().any(|wanted| wanted == key));
        if seen.is_empty() {
            self.mark_unread(keys);
        } else {
            self.mark_read(seen);
        }
    }

    /// Opens the item's snooze menu, or its reminder menu while it waits by
    /// hand. Expanded reviews have only the menu beside the note field.
    fn press_snooze(self, thread: &Thread, on_row: bool) {
        let kind = if thread.state == ThreadState::Waiting && thread.waiting.is_some() {
            "remind"
        } else {
            "snooze"
        };
        let review = self.reviewing() && self.listed.peek().contains(&thread.id);
        let place = if self.is_expanded(&thread.id) && (!on_row || review) {
            "detail"
        } else {
            "row"
        };
        let menu = format!("{kind}-{place}-{}", thread.id);
        reveal(format!("{menu}-trigger"));
        self.toggle_snooze_menu(menu);
    }
}

pub fn open_in_browser(url: String) {
    send_eval(OPEN_SCRIPT, url);
}

/// The row after or before `from`, staying at the ends, or the first or last
/// one when no row is current
pub fn step_row<'a, T: PartialEq>(rows: &'a [T], from: Option<&T>, forward: bool) -> Option<&'a T> {
    let at = from.and_then(|from| rows.iter().position(|row| row == from));
    match (at, forward) {
        (Some(at), true) => rows.get(at.saturating_add(1)).or_else(|| rows.last()),
        (Some(at), false) => rows.get(at.saturating_sub(1)),
        (None, true) => rows.first(),
        (None, false) => rows.last(),
    }
}

/// The row to focus once `leaving` goes: the one after it, or before it when
/// it is the last
fn neighbor<'a>(rows: &'a [ThreadId], leaving: &ThreadId) -> Option<&'a ThreadId> {
    let at = rows.iter().position(|row| row == leaving)?;
    rows.get(at.saturating_add(1))
        .or_else(|| at.checked_sub(1).and_then(|before| rows.get(before)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    fn rows(names: &[&str]) -> Vec<ThreadId> {
        names
            .iter()
            .map(|name| ThreadId::from_stored((*name).to_owned()))
            .collect()
    }

    #[rstest]
    #[case::next(Some("a"), true, Some("b"))]
    #[case::previous(Some("b"), false, Some("a"))]
    #[case::stays_at_the_end(Some("c"), true, Some("c"))]
    #[case::stays_at_the_start(Some("a"), false, Some("a"))]
    #[case::starts_at_the_top(None, true, Some("a"))]
    #[case::starts_at_the_bottom(None, false, Some("c"))]
    #[case::a_row_that_left(Some("gone"), true, Some("a"))]
    fn stepping_moves_one_row(
        #[case] from: Option<&str>,
        #[case] forward: bool,
        #[case] expected: Option<&str>,
    ) {
        let rows = rows(&["a", "b", "c"]);
        let from = from.map(|from| ThreadId::from_stored(from.to_owned()));
        assert_eq!(
            step_row(&rows, from.as_ref(), forward).map(ThreadId::as_str),
            expected
        );
    }

    #[rstest]
    #[case::the_next(&["a", "b"], "a", Some("b"))]
    #[case::the_one_before_the_last(&["a", "b"], "b", Some("a"))]
    #[case::none_left(&["a"], "a", None)]
    fn a_leaving_row_hands_over_to_a_neighbor(
        #[case] names: &[&str],
        #[case] leaving: &str,
        #[case] expected: Option<&str>,
    ) {
        let leaving = ThreadId::from_stored(leaving.to_owned());
        assert_eq!(
            neighbor(&rows(names), &leaving).map(ThreadId::as_str),
            expected
        );
    }
}
