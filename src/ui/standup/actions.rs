//! Opening, drafting, and closing the standup.

use crate::{
    api::{self, DraftedStandup, StandupPeriod, StandupPlan},
    ui::{
        AppState,
        shortcuts::focus,
        standup::{Standup, StandupEdit, TEXT_ID},
    },
};
use dioxus::{core::spawn_forever, prelude::*};

impl AppState {
    /// Opens the standup saved for this meeting, or drafts one when none is.
    /// An open one takes the focus instead, so its edits are never replaced
    /// here.
    pub fn draft_standup(mut self) {
        match *self.standup.shown.peek() {
            Standup::Closed => {}
            Standup::Drafting => return,
            Standup::Ready(_) => return focus(TEXT_ID.to_owned()),
        }
        spawn_forever(async move {
            let result = api::standup_plan().await;
            if *self.standup.shown.peek() != Standup::Closed {
                return;
            }
            match result {
                Ok(plan) => {
                    let saved = plan.saved.clone();
                    let period = saved.as_ref().and_then(|saved| saved.period);
                    self.standup.show_plan(plan, period);
                    let Some(saved) = saved else {
                        return self.redraft_standup();
                    };
                    self.notice.set(None);
                    self.standup
                        .shown
                        .set(Standup::Ready(StandupEdit::from(&saved)));
                    self.standup.saved.set(Some(saved));
                }
                Err(error) => self.fail(&error),
            }
        });
    }

    /// Drafts again only where the panel offers it, with a draft to replace.
    pub fn redraft_open_standup(self) {
        if matches!(*self.standup.shown.peek(), Standup::Ready(_)) {
            self.redraft_standup();
        }
    }

    /// Drafts a new standup in place of the one shown, which comes back if
    /// drafting fails. The saved one stays until the next save. Unless the
    /// user picked a period, it is the default as of now, as the panel can
    /// stay open past a meeting.
    fn redraft_standup(self) {
        if *self.standup.shown.peek() == Standup::Drafting
            || self.standup.period_problem.peek().is_some()
        {
            return;
        }
        let (request, previous) = self.start_drafting();
        spawn_forever(async move {
            let result = match api::standup_plan().await {
                Ok(plan) => match self.plan_draft(request, plan) {
                    Some(period) => api::draft_standup(period).await,
                    None => return,
                },
                Err(error) => Err(error),
            };
            self.finish_drafting(request, previous, result);
        });
    }

    /// Shows that a draft is being written; returns the number of its
    /// request and what was shown before
    fn start_drafting(mut self) -> (u64, Standup) {
        let request = self.standup.request.peek().wrapping_add(1);
        self.standup.request.set(request);
        (request, self.standup.shown.replace(Standup::Drafting))
    }

    /// Whether the panel still waits for the draft of `request`
    fn awaits_draft(self, request: u64) -> bool {
        *self.standup.shown.peek() == Standup::Drafting && *self.standup.request.peek() == request
    }

    /// Shows `plan` and returns the period to draft, unless the panel was
    /// closed or drafts something newer than `request`.
    fn plan_draft(self, request: u64, plan: StandupPlan) -> Option<StandupPeriod> {
        if !self.awaits_draft(request) {
            return None;
        }
        let chosen = *self.standup.chosen.peek();
        let period = chosen.unwrap_or(plan.period);
        self.standup.show_plan(plan, chosen);
        Some(period)
    }

    /// Shows the draft `request` was for, or `previous` again if it failed.
    /// A draft closed while drafting stays closed, and an older request
    /// never settles a newer one.
    fn finish_drafting(
        mut self,
        request: u64,
        previous: Standup,
        result: Result<DraftedStandup, ServerFnError>,
    ) {
        if !self.awaits_draft(request) {
            return;
        }
        match result {
            Ok(draft) => {
                self.notice.set(None);
                self.standup.shown.set(Standup::Ready(draft.into()));
            }
            Err(error) => {
                self.fail(&error);
                self.standup.shown.set(previous);
            }
        }
    }

    /// Closes the draft without saving it.
    pub fn close_standup(mut self) {
        self.standup.shown.set(Standup::Closed);
        self.standup.copied.set(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::{SavedStandup, StandupId, StandupStart},
        ui::{
            shortcuts::{keymap::Command, run::Focused},
            tests::Screen,
        },
    };
    use claims::{assert_none, assert_ok, assert_some};
    use jiff::Timestamp;
    use std::assert_matches;

    fn at(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    fn period() -> StandupPeriod {
        StandupPeriod {
            from: at("2026-12-07T08:00:00Z"),
            to: at("2026-12-10T08:00:00Z"),
        }
    }

    fn plan(period: StandupPeriod) -> StandupPlan {
        StandupPlan {
            period,
            starts: vec![StandupStart {
                meeting_at: period.from,
                from: period.from,
                held: true,
            }],
            time_zone: "Europe/Riga".to_owned(),
            loaded: Vec::new(),
            saved: None,
        }
    }

    fn type_text(mut state: AppState, text: &str) {
        if let Standup::Ready(edit) = &mut *state.standup.shown.write() {
            text.clone_into(&mut edit.text);
        }
    }

    #[test]
    fn keys_act_only_where_the_panel_offers_their_button() {
        let edits = || {
            Standup::Ready(StandupEdit {
                id: StandupId(1),
                text: "1. Shipped it".to_owned(),
                period: Some(period()),
                problem: None,
            })
        };
        let screen = Screen::start(Vec::new());
        let state = screen.state;
        let press = |command| {
            screen.in_runtime(|| state.run(command, &Focused::default()));
        };

        // Rendering would send the requests to the real backend.
        press(Command::RedraftStandup);
        assert_eq!(
            *state.standup.shown.peek(),
            Standup::Closed,
            "nothing to replace"
        );
        press(Command::SaveStandup);
        assert!(!*state.standup.saving.peek(), "nothing to save");

        screen.in_runtime(|| {
            let mut state = state;
            state.standup.shown.set(edits());
            state.standup.saved.set(Some(SavedStandup {
                id: StandupId(1),
                text: "1. Shipped it".to_owned(),
                saved_at: assert_ok!("2026-12-10T07:30:00Z".parse()),
                period: Some(period()),
            }));
        });
        press(Command::SaveStandup);
        assert!(!*state.standup.saving.peek(), "it is already saved");

        screen.in_runtime(|| type_text(state, "1. Shipped more"));
        press(Command::SaveStandup);
        assert!(*state.standup.saving.peek());

        press(Command::RedraftStandup);
        assert_eq!(*state.standup.shown.peek(), Standup::Drafting);

        press(Command::CloseStandup);
        assert_eq!(*state.standup.shown.peek(), Standup::Closed);
    }

    #[test]
    fn a_failed_draft_restores_only_the_edits_it_replaced() {
        let ready = |text: &str| {
            Standup::Ready(StandupEdit {
                id: StandupId(1),
                text: text.to_owned(),
                period: Some(period()),
                problem: None,
            })
        };
        let mut screen = Screen::start(Vec::new());
        screen.after(|mut state| {
            state.standup.shown.set(ready("Older edits"));
            let (stale, older) = state.start_drafting();
            // Closed, opened again, edited, and drafted again
            state.standup.shown.set(ready("Newer edits"));
            let (current, newer) = state.start_drafting();

            state.finish_drafting(stale, older, Err(ServerFnError::new("timed out")));
            assert_eq!(*state.standup.shown.peek(), Standup::Drafting);

            state.finish_drafting(current, newer, Err(ServerFnError::new("timed out")));
            assert_eq!(*state.standup.shown.peek(), ready("Newer edits"));
        });
    }

    #[test]
    fn choosing_a_period_validates_bounds_and_resets_on_default() {
        let mut screen = Screen::start(Vec::new());
        screen.after(|mut state| {
            state.standup.show_plan(plan(period()), None);
            state.standup.shown.set(Standup::Ready(StandupEdit {
                id: StandupId(1),
                text: "1. Shipped it".to_owned(),
                period: Some(period()),
                problem: None,
            }));
        });

        let earlier = StandupPeriod {
            from: at("2026-12-03T08:00:00Z"),
            ..period()
        };
        screen.after(|state| state.standup.choose(earlier));
        assert_eq!(*screen.state.standup.chosen.peek(), Some(earlier));
        assert_none!(screen.state.standup.period_problem.peek().as_ref());

        let empty = StandupPeriod {
            from: period().to,
            ..period()
        };
        screen.after(|state| state.standup.choose(empty));
        assert_some!(screen.state.standup.period_problem.peek().as_ref());
        screen.in_runtime(|| screen.state.redraft_open_standup());
        assert_matches!(
            *screen.state.standup.shown.peek(),
            Standup::Ready(_),
            "redraft is refused while the period is invalid"
        );

        screen.after(|state| state.standup.choose(period()));
        assert_none!(screen.state.standup.period_problem.peek().as_ref());
        assert_none!(*screen.state.standup.chosen.peek());
    }

    #[test]
    fn a_plan_for_an_abandoned_draft_changes_nothing() {
        let late = StandupPeriod {
            from: at("2026-12-03T08:00:00Z"),
            ..period()
        };
        let mut screen = Screen::start(Vec::new());
        screen.after(|state| {
            let (abandoned, _) = state.start_drafting();
            state.close_standup();
            let (current, _) = state.start_drafting();
            assert_eq!(state.plan_draft(current, plan(period())), Some(period()));

            assert_eq!(state.plan_draft(abandoned, plan(late)), None);
            assert_eq!(state.standup.period(), Some(period()));
        });
    }

    #[test]
    fn a_copied_standup_is_saved_after_the_panel_moved_on() {
        let copied = StandupEdit {
            id: StandupId(1),
            text: "1. Shipped it".to_owned(),
            period: Some(period()),
            problem: None,
        };
        let screen = Screen::start(Vec::new());
        screen.in_runtime(|| {
            let mut state = screen.state;
            state.standup.shown.set(Standup::Closed);
            state.standup.saved.set(Some(SavedStandup {
                id: copied.id,
                text: copied.text.clone(),
                saved_at: at("2026-12-10T07:30:00Z"),
                period: copied.period,
            }));
            state.save_edit(&copied);
            assert!(state.standup.to_save.peek().is_empty(), "already saved");

            // Other text is still being saved in its place
            state.standup.saving.set(true);
            state.save_edit(&copied);
            assert_eq!(
                *state.standup.to_save.peek(),
                [(copied.id, copied.text.clone())]
            );
        });
    }
}
