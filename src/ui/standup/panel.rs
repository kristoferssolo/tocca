//! The panel above the outline that shows the standup draft.

use crate::ui::{
    AppState,
    shortcuts::keymap::Command,
    standup::{Standup, TEXT_ID, period::StandupPeriodLine},
    time,
};
use dioxus::prelude::*;
use jiff::{Timestamp, tz::TimeZone};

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
    let period = state.standup.period();
    let invalid = state.standup.period_problem.read().is_some();
    // The text does not cover the period shown until it is drafted again
    let outdated = edit
        .as_ref()
        .is_some_and(|edit| edit.period.is_some() && edit.period != period);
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
                            "data-tip": shortcuts.tip("Copy to the clipboard and save", Command::CopyStandup),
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
                            class: if outdated && !invalid { "btn-primary" },
                            disabled: invalid,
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
            StandupPeriodLine {}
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
