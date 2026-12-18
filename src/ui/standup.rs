//! The standup draft above the outline: drafting it, editing it, and saving
//! it for later. It is never posted anywhere.

use crate::{
    api::{self, DraftedStandup, SavedStandup, StandupDraft, StandupId},
    ui::{
        AppState,
        shortcuts::{focus, keymap::Command},
        time,
    },
};
use dioxus::{core::spawn_forever, prelude::*};
use jiff::{Timestamp, tz::TimeZone};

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
    /// The text last copied, until the draft closes
    copied: Signal<Option<String>>,
}

pub fn use_standup_state() -> StandupState {
    StandupState {
        shown: use_signal(|| Standup::Closed),
        saved: use_signal(|| None),
        request: use_signal(|| 0),
        saving: use_signal(|| false),
        copied: use_signal(|| None),
    }
}

/// The draft as the user has edited it so far
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandupEdit {
    /// The standup that saving keeps it as
    id: StandupId,
    text: String,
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
    fn from(DraftedStandup { id, draft }: DraftedStandup) -> Self {
        let text = draft.text();
        let problem = match draft {
            StandupDraft::Items { .. } => None,
            StandupDraft::Unparsed { problem, .. } => Some(problem),
        };
        Self { id, text, problem }
    }
}

impl From<&SavedStandup> for StandupEdit {
    fn from(saved: &SavedStandup) -> Self {
        Self {
            id: saved.id,
            text: saved.text.clone(),
            problem: None,
        }
    }
}

impl AppState {
    /// Opens the saved standup, or drafts one when none is saved. An open
    /// one takes the focus instead, so its edits are never replaced here.
    pub fn draft_standup(mut self) {
        match *self.standup.shown.peek() {
            Standup::Closed => {}
            Standup::Drafting => return,
            Standup::Ready(_) => return focus(TEXT_ID.to_owned()),
        }
        spawn_forever(async move {
            let result = api::saved_standup().await;
            if *self.standup.shown.peek() != Standup::Closed {
                return;
            }
            match result {
                Ok(Some(saved)) => {
                    self.notice.set(None);
                    self.standup
                        .shown
                        .set(Standup::Ready(StandupEdit::from(&saved)));
                    self.standup.saved.set(Some(saved));
                }
                Ok(None) => self.redraft_standup(),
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
    /// drafting fails. The saved one stays until the next save.
    fn redraft_standup(self) {
        if *self.standup.shown.peek() == Standup::Drafting {
            return;
        }
        let (request, previous) = self.start_drafting();
        spawn_forever(async move {
            let result = api::draft_standup().await;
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

    /// Shows the draft `request` was for, or `previous` again if it failed.
    /// A draft closed while drafting stays closed, and an older request
    /// never settles a newer one.
    fn finish_drafting(
        mut self,
        request: u64,
        previous: Standup,
        result: Result<DraftedStandup, ServerFnError>,
    ) {
        if *self.standup.shown.peek() != Standup::Drafting
            || *self.standup.request.peek() != request
        {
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

    /// Saves the standup as edited, unless that would change nothing. The
    /// standups saved before are kept.
    pub fn save_standup(mut self) {
        let (id, text) = match &*self.standup.shown.peek() {
            Standup::Ready(edit) if edit.can_save(self.standup.saved.peek().as_ref()) => {
                (edit.id, edit.text.clone())
            }
            _ => return,
        };
        if self.standup.saving.replace(true) {
            return;
        }
        spawn_forever(async move {
            match api::save_standup(id, text).await {
                Ok(saved) => {
                    self.notice.set(None);
                    self.keep_saved(id, saved);
                }
                Err(error) => self.fail(&error),
            }
            self.standup.saving.set(false);
        });
    }

    /// Keeps `saved` as the last saved standup. The draft saved as `id` is
    /// that standup from now on, also when it was saved as a new one because
    /// a later draft had replaced it.
    fn keep_saved(mut self, id: StandupId, saved: SavedStandup) {
        if let Standup::Ready(edit) = &mut *self.standup.shown.write()
            && edit.id == id
            && id != saved.id
        {
            edit.id = saved.id;
        }
        self.standup.saved.set(Some(saved));
    }

    /// Copies the standup as edited to the clipboard.
    pub fn copy_standup(mut self) {
        let text = match &*self.standup.shown.peek() {
            Standup::Ready(edit) => edit.text.clone(),
            Standup::Closed | Standup::Drafting => return,
        };
        spawn_forever(async move {
            let eval = document::eval(COPY_SCRIPT);
            let done = eval.send(&text).is_ok() && eval.join::<bool>().await.unwrap_or(false);
            self.standup.copied.set(done.then_some(text));
        });
    }

    /// Closes the draft without saving it.
    pub fn close_standup(mut self) {
        self.standup.shown.set(Standup::Closed);
        self.standup.copied.set(None);
    }
}

/// The standup draft, ready to edit, save, and copy
#[component]
pub fn StandupPanel(standup: Standup) -> Element {
    let state = use_context::<AppState>();
    let shortcuts = state.shortcuts;
    let edit = match standup {
        Standup::Ready(edit) => Some(edit),
        Standup::Drafting | Standup::Closed => None,
    };
    let saved_at = edit.as_ref().and_then(|edit| {
        let saved = state.standup.saved.read();
        let saved = saved.as_ref().filter(|saved| edit.matches(saved))?;
        Some(time::day(
            saved.saved_at,
            Timestamp::now(),
            &TimeZone::system(),
            true,
        ))
    });
    let can_save = !*state.standup.saving.read()
        && edit
            .as_ref()
            .is_some_and(|edit| edit.can_save(state.standup.saved.read().as_ref()));
    rsx! {
        section {
            class: "fade-in work-detail mb-4 ml-1.5",
            aria_label: "Standup draft",
            div { class: "flex flex-wrap items-center gap-x-2.5 gap-y-1 pb-1",
                h2 { class: "font-semibold text-text", "Standup draft" }
                if let Some(saved_at) = &saved_at {
                    span { class: "text-xs text-muted", "Saved {saved_at}" }
                }
                span { class: "ml-auto flex items-center gap-1.5",
                    if let Some(edit) = &edit {
                        button {
                            r#type: "button",
                            class: "btn",
                            disabled: !can_save,
                            "data-tip": shortcuts.tip("Save for later", Command::SaveStandup),
                            aria_keyshortcuts: shortcuts.aria(Command::SaveStandup),
                            onclick: move |_| state.save_standup(),
                            "Save"
                        }
                        button {
                            r#type: "button",
                            class: "btn",
                            "data-tip": shortcuts.tip("Copy to the clipboard", Command::CopyStandup),
                            aria_keyshortcuts: shortcuts.aria(Command::CopyStandup),
                            onclick: move |_| state.copy_standup(),
                            if state.standup.copied.read().as_ref() == Some(&edit.text) {
                                "Copied"
                            } else {
                                "Copy"
                            }
                        }
                        button {
                            r#type: "button",
                            class: "btn",
                            "data-tip": shortcuts.tip("Replace with a new draft", Command::RedraftStandup),
                            aria_keyshortcuts: shortcuts.aria(Command::RedraftStandup),
                            onclick: move |_| state.redraft_open_standup(),
                            "Draft again"
                        }
                    }
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-tip": shortcuts.tip("Close the draft", Command::CloseStandup),
                        aria_keyshortcuts: shortcuts.aria(Command::CloseStandup),
                        onclick: move |_| state.close_standup(),
                        "Close"
                    }
                }
            }
            div { class: "max-w-[75ch] space-y-3 pt-2",
                if let Some(edit) = edit {
                    if let Some(problem) = edit.problem {
                        p { class: "text-muted",
                            "The reply was not in the expected format: {problem}"
                        }
                    }
                    StandupText {}
                } else {
                    p { class: "text-muted", "Drafting…" }
                }
            }
        }
    }
}

/// The draft's text field. The webview owns it while the user types, as
/// writing each keystroke back can move the caret, so it takes the text only
/// when it mounts.
#[component]
fn StandupText() -> Element {
    let mut standup = use_context::<AppState>().standup.shown;
    let initial = use_hook(|| match &*standup.peek() {
        Standup::Ready(edit) => edit.text.clone(),
        Standup::Drafting | Standup::Closed => String::new(),
    });
    rsx! {
        textarea {
            id: TEXT_ID,
            class: "settings-input standup-text",
            aria_label: "Standup text",
            rows: 6,
            initial_value: "{initial}",
            oninput: move |event| {
                if let Standup::Ready(edit) = &mut *standup.write() {
                    edit.text = event.value();
                }
            },
        }
    }
}

/// Copies the text it receives to the clipboard and answers `true`.
const COPY_SCRIPT: &str = "await navigator.clipboard.writeText(await dioxus.recv()); return true;";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::Inbox,
        ui::{shortcuts::run::Focused, use_app_state},
    };
    use claims::{assert_ok, assert_some};
    use dioxus::core::NoOpMutations;
    use std::{cell::RefCell, rc::Rc};

    #[derive(Clone)]
    struct HarnessProps(Rc<RefCell<Option<AppState>>>);

    impl PartialEq for HarnessProps {
        fn eq(&self, other: &Self) -> bool {
            Rc::ptr_eq(&self.0, &other.0)
        }
    }

    #[allow(non_snake_case)]
    fn Harness(HarnessProps(handle): HarnessProps) -> Element {
        let state = use_app_state(Inbox::default());
        *handle.borrow_mut() = Some(state);
        rsx! {
            StandupPanel { standup: state.standup.shown.read().clone() }
        }
    }

    struct Screen {
        vdom: VirtualDom,
        state: AppState,
    }

    impl Screen {
        fn new() -> Self {
            let handle = Rc::new(RefCell::new(None));
            let mut vdom = VirtualDom::new_with_props(Harness, HarnessProps(Rc::clone(&handle)));
            vdom.rebuild_in_place();
            let state = assert_some!(*handle.borrow());
            Self { vdom, state }
        }

        fn after(&mut self, change: impl FnOnce(AppState)) -> String {
            let state = self.state;
            self.vdom.in_runtime(|| change(state));
            self.vdom.render_immediate(&mut NoOpMutations);
            dioxus::ssr::render(&self.vdom)
        }
    }

    fn type_text(mut state: AppState, text: &str) {
        if let Standup::Ready(edit) = &mut *state.standup.shown.write() {
            text.clone_into(&mut edit.text);
        }
    }

    /// Whether Save can be pressed
    fn can_save(html: &str) -> bool {
        let before = assert_some!(html.split(">Save</button>").next());
        let button = assert_some!(before.rsplit("<button").next());
        !button.contains("disabled=true")
    }

    #[test]
    fn save_is_offered_only_for_text_that_is_not_saved() {
        let mut screen = Screen::new();
        let html = screen.after(|mut state| {
            state.standup.shown.set(Standup::Ready(
                DraftedStandup {
                    id: StandupId(2),
                    draft: StandupDraft::Items {
                        since_last_meeting: "Shipped the export".to_owned(),
                        next_work: "Phone numbers".to_owned(),
                        blockers: "None".to_owned(),
                    },
                }
                .into(),
            ));
        });
        assert!(
            html.contains("1. Shipped the export\n2. Phone numbers\n3. None"),
            "{html}"
        );
        assert!(can_save(&html), "{html}");

        let html = screen.after(|mut state| {
            type_text(state, "1. Shipped the CSV export\n");
            state.standup.saved.set(Some(SavedStandup {
                id: StandupId(1),
                text: "1. Shipped the CSV export".to_owned(),
                saved_at: assert_ok!("2026-12-07T07:30:00Z".parse()),
            }));
        });
        assert!(
            can_save(&html),
            "an earlier standup that reads the same is another one: {html}"
        );

        let html = screen.after(|mut state| {
            state.standup.saved.set(Some(SavedStandup {
                id: StandupId(2),
                text: "1. Shipped the CSV export".to_owned(),
                saved_at: assert_ok!("2026-12-10T07:30:00Z".parse()),
            }));
        });
        assert!(html.contains("Saved "), "{html}");
        assert!(!can_save(&html), "{html}");
        // Typing must not write the text back into the field.
        assert!(!html.contains("CSV"), "{html}");

        let html = screen.after(|state| type_text(state, "1. Shipped it"));
        assert!(!html.contains("Saved "), "{html}");
        assert!(can_save(&html), "{html}");

        let html = screen.after(|state| type_text(state, " \n"));
        assert!(!can_save(&html), "a blank draft cannot be saved: {html}");
    }

    #[test]
    fn keys_act_only_where_the_panel_offers_their_button() {
        let edits = || {
            Standup::Ready(StandupEdit {
                id: StandupId(1),
                text: "1. Shipped it".to_owned(),
                problem: None,
            })
        };
        let screen = Screen::new();
        let state = screen.state;
        let press = |command| {
            screen
                .vdom
                .in_runtime(|| state.run(command, &Focused::default()));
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

        screen.vdom.in_runtime(|| {
            let mut state = state;
            state.standup.shown.set(edits());
            state.standup.saved.set(Some(SavedStandup {
                id: StandupId(1),
                text: "1. Shipped it".to_owned(),
                saved_at: assert_ok!("2026-12-10T07:30:00Z".parse()),
            }));
        });
        press(Command::SaveStandup);
        assert!(!*state.standup.saving.peek(), "it is already saved");

        screen
            .vdom
            .in_runtime(|| type_text(state, "1. Shipped more"));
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
                problem: None,
            })
        };
        let mut screen = Screen::new();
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
}
