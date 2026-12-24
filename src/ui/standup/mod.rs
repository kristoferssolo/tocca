//! The standup draft above the outline: drafting it, editing it, and saving
//! it for later. It is never posted anywhere.

mod actions;
mod panel;
mod period;
mod saving;

use crate::api::{
    DraftedStandup, SavedStandup, StandupDraft, StandupId, StandupPeriod, StandupPlan,
};
pub use crate::ui::standup::panel::StandupPanel;
use dioxus::prelude::*;
use std::collections::VecDeque;

const TEXT_ID: &str = "standup-text";

/// The standup draft above the outline
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standup {
    Closed,
    Drafting,
    Ready(StandupEdit),
}

/// The standup's state
#[derive(Clone, Copy)]
pub struct StandupState {
    pub shown: Signal<Standup>,
    /// The standup last saved, once it is known
    saved: Signal<Option<SavedStandup>>,
    /// Counts requests for a draft, so an older one never settles a newer one
    request: Signal<u64>,
    /// A save is running
    saving: Signal<bool>,
    /// Texts still to save, oldest first
    to_save: Signal<VecDeque<(StandupId, String)>>,
    /// The text last copied, until the draft closes
    copied: Signal<Option<String>>,
    /// What the next standup covers by default, once it is known
    plan: Signal<Option<StandupPlan>>,
    /// The period the user picked in place of the plan's
    chosen: Signal<Option<StandupPeriod>>,
    /// Why nothing can be drafted for the period as typed
    period_problem: Signal<Option<&'static str>>,
    /// Counts changes of the period from outside its fields, which then show
    /// it. The webview owns them while the user types.
    period_changes: Signal<u64>,
}

impl StandupState {
    /// The period the next draft covers
    fn period(self) -> Option<StandupPeriod> {
        let chosen = *self.chosen.read();
        chosen.or_else(|| self.plan.read().as_ref().map(|plan| plan.period))
    }

    /// Picks `period` for the next draft, as typed into the fields.
    fn choose(mut self, period: StandupPeriod) {
        let planned = self.plan.peek().as_ref().map(|plan| plan.period);
        self.chosen.set((planned != Some(period)).then_some(period));
        self.period_problem
            .set((period.from >= period.to).then_some("The start must be before the standup."));
    }

    /// Keeps `plan` with `chosen` in place of its period, and shows the
    /// result in the fields.
    fn show_plan(mut self, plan: StandupPlan, chosen: Option<StandupPeriod>) {
        let period = chosen.unwrap_or(plan.period);
        let changed = self.period() != Some(period);
        self.plan.set(Some(plan));
        self.choose(period);
        if changed {
            self.show_in_fields();
        }
    }

    /// Makes the fields show the period again.
    fn show_in_fields(mut self) {
        let changes = self.period_changes.peek().wrapping_add(1);
        self.period_changes.set(changes);
    }
}

pub fn use_standup_state() -> StandupState {
    StandupState {
        shown: use_signal(|| Standup::Closed),
        saved: use_signal(|| None),
        request: use_signal(|| 0),
        saving: use_signal(|| false),
        to_save: use_signal(VecDeque::new),
        copied: use_signal(|| None),
        plan: use_signal(|| None),
        chosen: use_signal(|| None),
        period_problem: use_signal(|| None),
        period_changes: use_signal(|| 0),
    }
}

/// The draft as the user has edited it so far
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandupEdit {
    /// The standup that saving keeps it as
    id: StandupId,
    text: String,
    /// What it was drafted for, if that is known
    period: Option<StandupPeriod>,
    /// Why the reply it came from did not have the expected items
    problem: Option<String>,
}

impl StandupEdit {
    /// Whether `saved` is this standup as it reads now, so that saving would
    /// change nothing. A save trims the text.
    fn matches(&self, saved: &SavedStandup) -> bool {
        self.id == saved.id && self.text.trim() == saved.text
    }

    /// Whether there is text that `saved` does not hold yet
    fn can_save(&self, saved: Option<&SavedStandup>) -> bool {
        !self.text.trim().is_empty() && !saved.is_some_and(|saved| self.matches(saved))
    }
}

impl From<DraftedStandup> for StandupEdit {
    fn from(DraftedStandup { id, draft, period }: DraftedStandup) -> Self {
        let text = draft.text();
        let problem = match draft {
            StandupDraft::Items { .. } => None,
            StandupDraft::Unparsed { problem, .. } => Some(problem),
        };
        Self {
            id,
            text,
            period: Some(period),
            problem,
        }
    }
}

impl From<&SavedStandup> for StandupEdit {
    fn from(saved: &SavedStandup) -> Self {
        Self {
            id: saved.id,
            text: saved.text.clone(),
            period: saved.period,
            problem: None,
        }
    }
}
