//! Snoozing an item: the menu of presets off each snooze button, the custom
//! snooze dialog, and the editor for the presets in Settings. Behavior and
//! copy follow t3code's snooze menu, `CustomSnoozeDialog`, and snooze options
//! setting; [`presets`] holds the ported time logic and its license. The same
//! menu and dialog set the reminder of an item waiting on someone else.

mod custom;
mod menu;
mod options;
pub mod presets;

pub use crate::ui::snooze::{
    custom::CustomSnoozeSlot,
    menu::{SnoozeMenu, SnoozeMenuPopup, step_focus},
    options::SnoozeOptions,
};
use crate::{
    domain::ThreadId,
    ui::{
        AppState, FOCUS_AFTER_RENDER_SCRIPT, PRESETS_KEY,
        icons::Glyph,
        save_storage, send_eval, shortcuts,
        snooze::presets::{SnoozeOption, SnoozePreset},
        view,
    },
};
use dioxus::prelude::*;
use jiff::{Timestamp, ZonedDateTime, tz::TimeZone};

/// The custom snooze dialog's first field, focused when it opens
const CUSTOM_FIRST_FIELD: &str = "custom-snooze-date";

fn local_now() -> ZonedDateTime {
    Timestamp::now().to_zoned_datetime(TimeZone::system())
}

impl AppState {
    /// Hides item `id` until `until` and offers Undo.
    fn snooze(self, id: ThreadId, until: Timestamp) {
        let text = presets::snoozed_text(until, &local_now());
        let returns = (!presets::is_indefinite(until)).then_some(view::SNOOZE_RETURNS);
        self.mark(crate::api::snooze(id.clone(), until), id, text, returns);
    }

    /// Puts item `id` in Waiting, to come back at `remind_at` unless someone
    /// responds first, and offers Undo.
    pub(super) fn wait(self, id: ThreadId, remind_at: Option<Timestamp>) {
        let text = remind_at.map_or_else(
            || {
                let title = self
                    .inbox
                    .peek()
                    .threads
                    .iter()
                    .find(|thread| thread.id == id)
                    .map_or_else(|| "thread".to_owned(), |thread| thread.title.clone());
                format!("Waiting on {title}")
            },
            |remind_at| presets::reminder_text(remind_at, &local_now()),
        );
        let returns = Some(view::WAIT_RETURNS);
        self.mark(crate::api::wait(id.clone(), remind_at), id, text, returns);
    }

    /// Snoozes item `id`, or sets its reminder for `kind`, with the option
    /// `picked` from the menu `shown`.
    fn snooze_with(mut self, id: ThreadId, kind: MenuKind, shown: &[SnoozeOption], picked: &str) {
        let presets = self.snooze_presets.peek().clone();
        match (presets::pick(shown, picked, &presets, &local_now()), kind) {
            (Some(option), MenuKind::Snooze) => self.snooze(id, option.until),
            (Some(option), MenuKind::Remind) => self.wait(id, Some(option.until)),
            (None, _) => self.notice.set(Some(
                "That time has passed. Choose another time.".to_owned(),
            )),
        }
        self.close_snooze_menu();
    }

    /// Opens the snooze menu `menu` with its first preset focused, or closes
    /// it when it is open. Only one menu is open at a time.
    pub(super) fn toggle_snooze_menu(mut self, menu: String) {
        if self.snooze_menu.peek().as_deref() == Some(menu.as_str()) {
            self.close_snooze_menu();
            return;
        }
        let first = format!("{menu}-0");
        self.snooze_menu.set(Some(menu));
        shortcuts::focus(first);
    }

    pub(super) fn close_snooze_menu(mut self) {
        if self.snooze_menu.peek().is_some() {
            self.snooze_menu.set(None);
        }
        self.shortcuts.forget_successor();
    }

    fn open_custom_snooze(mut self, id: ThreadId, kind: MenuKind) {
        self.snooze_menu.set(None);
        self.custom_snooze.set(Some((id, kind)));
        send_eval(FOCUS_AFTER_RENDER_SCRIPT, CUSTOM_FIRST_FIELD);
    }

    /// Replaces the snooze presets and saves them in the webview.
    fn set_snooze_presets(mut self, presets: Vec<SnoozePreset>) {
        self.snooze_presets.set(presets.clone());
        save_storage(PRESETS_KEY, presets);
    }
}

/// What a snooze menu, or the custom dialog it opens, sets
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MenuKind {
    /// Hides the item until the chosen time
    #[default]
    Snooze,
    /// Waits on someone else, and brings the item back at the chosen time
    /// unless they respond first
    Remind,
}

impl MenuKind {
    const fn label(self) -> &'static str {
        match self {
            Self::Snooze => "Snooze",
            Self::Remind => "Remind",
        }
    }

    /// Waiting items show both buttons side by side, so each has its own icon
    const fn glyph(self) -> Glyph {
        match self {
            Self::Snooze => Glyph::Clock,
            Self::Remind => Glyph::Bell,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{api::Inbox, ui::use_app_state};
    use dioxus::core::NoOpMutations;
    use jiff::SignedDuration;
    use std::{cell::RefCell, rc::Rc, sync::Arc};

    /// Renders `view` with app state that the test can change between renders
    #[derive(Clone)]
    struct HarnessProps {
        view: fn() -> Element,
        handle: Rc<RefCell<Option<AppState>>>,
    }

    impl PartialEq for HarnessProps {
        fn eq(&self, other: &Self) -> bool {
            Rc::ptr_eq(&self.handle, &other.handle)
        }
    }

    #[allow(non_snake_case)]
    fn Harness(props: HarnessProps) -> Element {
        let HarnessProps { view, handle } = props;
        let state = use_app_state(Inbox {
            revision: 1,
            threads: Arc::from(Vec::new()),
            sources: Vec::new(),
            setup: Vec::new(),
            needs_config: false,
            fixtures: false,
            mention_names: Vec::new(),
            generation: 0,
        });
        *handle.borrow_mut() = Some(state);
        view()
    }

    struct Screen {
        vdom: VirtualDom,
        state: AppState,
    }

    impl Screen {
        fn new(view: fn() -> Element) -> Self {
            let handle = Rc::new(RefCell::new(None));
            let mut vdom = VirtualDom::new_with_props(
                Harness,
                HarnessProps {
                    view,
                    handle: Rc::clone(&handle),
                },
            );
            vdom.rebuild_in_place();
            let state = handle.borrow().expect("state initialized");
            Self { vdom, state }
        }

        /// Changes the state, then renders as the webview would show it
        fn after(&mut self, change: impl FnOnce(AppState)) -> String {
            let state = self.state;
            self.vdom.in_runtime(|| change(state));
            self.vdom.render_immediate(&mut NoOpMutations);
            dioxus::ssr::render(&self.vdom)
        }
    }

    fn row_menu() -> Element {
        rsx! {
            SnoozeMenu {
                id: ThreadId::from_stored("ticket:OPS-1".to_owned()),
                menu_id: "menu".to_owned(),
                labelled: false,
            }
        }
    }

    fn remind_menu() -> Element {
        rsx! {
            SnoozeMenu {
                id: ThreadId::from_stored("ticket:OPS-1".to_owned()),
                menu_id: "menu".to_owned(),
                labelled: true,
                kind: MenuKind::Remind,
            }
        }
    }

    fn remind_menu_with_reminder() -> Element {
        rsx! {
            SnoozeMenu {
                id: ThreadId::from_stored("ticket:OPS-1".to_owned()),
                menu_id: "menu".to_owned(),
                labelled: true,
                kind: MenuKind::Remind,
                reminder: Timestamp::now(),
            }
        }
    }

    #[rstest::rstest]
    #[case::without_a_reminder(remind_menu, &["In 1 hour", "In 3 hours", "Custom…"])]
    #[case::with_a_reminder(remind_menu_with_reminder, &["In 1 hour", "In 3 hours", "No reminder", "Custom…"])]
    fn the_remind_menu_offers_presets_and_clears_only_a_set_reminder(
        #[case] view: fn() -> Element,
        #[case] rows: &[&str],
    ) {
        let mut screen = Screen::new(view);
        let closed = screen.after(durations);
        assert!(closed.contains(">Remind<"), "{closed}");
        let open = screen.after(|mut state| state.snooze_menu.set(Some("menu".to_owned())));
        assert!(!open.contains("Indefinitely"), "{open}");
        assert_eq!(
            open.contains("No reminder"),
            rows.contains(&"No reminder"),
            "{open}"
        );
        let positions = rows
            .iter()
            .map(|row| open.find(row).unwrap_or_else(|| panic!("{row} in {open}")))
            .collect::<Vec<_>>();
        assert!(positions.is_sorted(), "{open}");
        let last = rows.len().saturating_sub(1);
        assert!(open.contains(&format!(r#"id="menu-{last}""#)), "{open}");
    }

    fn durations(mut state: AppState) {
        state.snooze_presets.set(vec![
            SnoozePreset::After { minutes: 180 },
            SnoozePreset::After { minutes: 60 },
        ]);
    }

    #[test]
    fn the_menu_opens_with_presets_soonest_first_then_custom() {
        let mut screen = Screen::new(row_menu);
        let closed = screen.after(durations);
        assert!(closed.contains("aria-expanded=false"), "{closed}");
        assert!(!closed.contains(r#"role="menu""#), "{closed}");

        let open = screen.after(|mut state| state.snooze_menu.set(Some("menu".to_owned())));
        assert!(open.contains("aria-expanded=true"), "{open}");
        let rows = ["In 1 hour", "In 3 hours", "Indefinitely", "Custom…"];
        let positions = rows
            .iter()
            .map(|row| open.find(row).unwrap_or_else(|| panic!("{row} in {open}")))
            .collect::<Vec<_>>();
        assert!(positions.is_sorted(), "{open}");
        // The first preset carries the id the button focuses on opening.
        let first = open.find(r#"id="menu-0""#).expect("first row");
        assert!(first < positions[0], "{open}");

        let other = screen.after(|mut state| state.snooze_menu.set(Some("other".to_owned())));
        assert!(!other.contains(r#"role="menu""#), "{other}");

        screen.after(|mut state| state.snooze_menu.set(Some("menu".to_owned())));
        let closed = screen.after(AppState::close_snooze_menu);
        assert!(!closed.contains(r#"role="menu""#), "{closed}");
    }

    /// The row menu, shown while Settings is closed, to stand in for a row
    /// that leaves and comes back
    fn leaving_row() -> Element {
        let state = use_context::<AppState>();
        if (state.settings.open)() {
            return rsx! {};
        }
        row_menu()
    }

    #[test]
    fn a_menu_whose_row_leaves_stays_closed_when_the_row_returns() {
        let mut screen = Screen::new(leaving_row);
        let open = screen.after(|mut state| state.snooze_menu.set(Some("menu".to_owned())));
        assert!(open.contains(r#"role="menu""#), "{open}");
        screen.after(|mut state| state.settings.open.set(true));
        let back = screen.after(|mut state| state.settings.open.set(false));
        assert!(back.contains("aria-expanded=false"), "{back}");
        assert!(!back.contains(r#"role="menu""#), "{back}");
    }

    /// The editor, mounted while Settings is open, as the screen mounts it
    fn editor() -> Element {
        let state = use_context::<AppState>();
        if !(state.settings.open)() {
            return rsx! {};
        }
        rsx! {
            SnoozeOptions {}
        }
    }

    #[test]
    fn the_editor_offers_reset_only_for_changed_presets_and_stops_at_the_limit() {
        let mut screen = Screen::new(editor);
        let defaults = screen.after(|mut state| state.settings.open.set(true));
        assert!(defaults.contains("Snooze options"), "{defaults}");
        assert!(!defaults.contains(">Reset<"), "{defaults}");
        assert!(defaults.contains("Menu now: "), "{defaults}");
        assert!(!defaults.contains("Up to 8 options"), "{defaults}");

        let full = screen.after(|mut state| {
            state.settings.open.set(false);
            state.snooze_presets.set(
                (1..=8)
                    .map(|hours| SnoozePreset::After {
                        minutes: hours * 60,
                    })
                    .collect(),
            );
        });
        assert!(!full.contains("Snooze options"), "{full}");
        let full = screen.after(|mut state| state.settings.open.set(true));
        assert!(full.contains(">Reset<"), "{full}");
        assert!(full.contains("Up to 8 options"), "{full}");
        assert!(full.contains("disabled"), "{full}");
        assert_eq!(full.matches(r#"role="group""#).count(), 8, "{full}");
    }

    #[test]
    fn the_editor_follows_presets_that_load_after_it_opens() {
        let mut screen = Screen::new(editor);
        let defaults = screen.after(|mut state| state.settings.open.set(true));
        assert!(!defaults.contains(">Reset<"), "{defaults}");

        screen.after(durations);
        let loaded = screen.after(|_| {});

        assert_eq!(loaded.matches(r#"role="group""#).count(), 2, "{loaded}");
        assert!(loaded.contains(">Reset<"), "{loaded}");
    }

    #[test]
    fn the_editor_says_why_the_menu_leaves_a_row_out() {
        let mut screen = Screen::new(editor);
        let html = screen.after(|mut state| {
            state.snooze_presets.set(vec![
                SnoozePreset::After { minutes: 60 },
                SnoozePreset::After { minutes: 60 },
            ]);
            state.settings.open.set(true);
        });
        assert!(html.contains("Duplicate of an option above"), "{html}");
        assert!(
            html.contains("Menu now: In 1 hour · Indefinitely"),
            "{html}"
        );
    }

    fn dialog() -> Element {
        rsx! {
            CustomSnoozeSlot {}
        }
    }

    #[test]
    fn the_custom_dialog_opens_on_a_date_an_hour_ahead_and_closes() {
        let mut screen = Screen::new(dialog);
        let html = screen.after(|mut state| {
            state.custom_snooze.set(Some((
                ThreadId::from_stored("ticket:OPS-1".to_owned()),
                MenuKind::Snooze,
            )));
        });
        assert!(html.contains(r#"role="dialog""#), "{html}");
        assert!(html.contains("aria-pressed=true>Date and time"), "{html}");
        assert!(
            html.contains(&format!(r#"id="{CUSTOM_FIRST_FIELD}""#)),
            "{html}"
        );
        let hour_ahead = local_now()
            .checked_add(SignedDuration::from_hours(1))
            .expect("in range");
        let today = local_now().date().to_string();
        assert!(html.contains(&format!(r#"min="{today}""#)), "{html}");
        assert!(html.contains(&hour_ahead.date().to_string()), "{html}");

        let closed = screen.after(|mut state| state.custom_snooze.set(None));
        assert!(!closed.contains(r#"role="dialog""#), "{closed}");
    }

    #[test]
    fn the_custom_dialog_sets_a_reminder_for_a_waiting_item() {
        let mut screen = Screen::new(dialog);
        let html = screen.after(|mut state| {
            state.custom_snooze.set(Some((
                ThreadId::from_stored("ticket:OPS-1".to_owned()),
                MenuKind::Remind,
            )));
        });
        assert!(html.contains("Custom reminder"), "{html}");
        assert!(html.contains(">Remind</button>"), "{html}");
        assert!(!html.contains("Snooze for"), "{html}");
    }
}
