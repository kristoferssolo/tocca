//! Snoozing an item: the menu of presets off each snooze button, the custom
//! snooze dialog, and the editor for the presets in Settings. Behavior and
//! copy follow t3code's snooze menu, `CustomSnoozeDialog`, and snooze options
//! setting; [`presets`] holds the ported time logic and its license. The same
//! menu and dialog set the reminder of an item waiting on someone else.

mod custom;
mod menu;
mod options;
pub mod presets;
#[cfg(test)]
mod tests;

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
