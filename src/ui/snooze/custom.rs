//! The custom snooze and wait-reminder dialog, letting the user pick a date
//! and time or a duration.

use crate::{
    domain::ThreadId,
    ui::{
        AppState,
        settings::Page,
        snooze::{
            CUSTOM_FIRST_FIELD, MenuKind, local_now,
            presets::{self, CustomSnooze, DurationUnit},
        },
    },
};
use dioxus::prelude::*;
use jiff::SignedDuration;
use std::iter;

/// Which half of the custom snooze dialog shows
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CustomMode {
    Date,
    Duration,
}

/// The custom snooze dialog, while one is open.
#[component]
pub fn CustomSnoozeSlot() -> Element {
    let app = use_context::<AppState>();
    let Some((thread, kind)) = app.custom_snooze.read().clone() else {
        return rsx! {};
    };
    rsx! {
        for key in iter::once(format!("{thread}-{kind:?}")) {
            CustomSnoozeDialog { key: "{key}", thread: thread.clone(), kind }
        }
    }
}

/// Snoozes one item, or sets its wait reminder, at a date and time or after
/// a duration. It starts an hour from now. Escape or a click outside cancels
/// it.
#[component]
fn CustomSnoozeDialog(thread: ThreadId, kind: MenuKind) -> Element {
    let mut app = use_context::<AppState>();
    let initial = use_hook(|| {
        let now = local_now();
        now.checked_add(SignedDuration::from_hours(1))
            .unwrap_or(now)
    });
    let mut mode = use_signal(|| CustomMode::Date);
    let mut date = use_signal(|| initial.date().to_string());
    let mut time = use_signal(|| initial.strftime("%H:%M").to_string());
    let mut amount = use_signal(|| "2".to_owned());
    let mut unit = use_signal(|| DurationUnit::Hours);
    let mut error = use_signal(|| None::<&'static str>);
    // Read on each render, so a dialog redrawn after midnight stops offering yesterday.
    let today = local_now().date().to_string();
    let mut close = move || {
        app.custom_snooze.set(None);
        app.shortcuts.forget_successor();
    };
    let mut submit = move || {
        let (date, time, amount) = (date(), time(), amount());
        let input = match mode() {
            CustomMode::Date => CustomSnooze::Date {
                date: &date,
                time: &time,
            },
            CustomMode::Duration => CustomSnooze::Duration {
                amount: &amount,
                unit: unit(),
            },
        };
        let Some(until) = presets::resolve_custom(input, &local_now()) else {
            error.set(Some(match mode() {
                CustomMode::Date => "Choose a valid date and time in the future.",
                CustomMode::Duration => "Enter a positive duration.",
            }));
            return;
        };
        match kind {
            MenuKind::Snooze => app.snooze(thread.clone(), until),
            MenuKind::Remind => app.wait(thread.clone(), Some(until)),
        }
        close();
    };
    let mut choose = move |next: CustomMode| {
        mode.set(next);
        error.set(None);
    };
    rsx! {
        div {
            class: "dialog-backdrop",
            "aria-hidden": "true",
            onclick: move |_| close(),
        }
        div {
            class: "dialog",
            role: "dialog",
            aria_modal: "true",
            aria_labelledby: "custom-snooze-title",
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    close();
                }
            },
            form {
                class: "flex flex-col gap-4",
                onsubmit: move |event| {
                    event.prevent_default();
                    submit();
                },
                h2 {
                    id: "custom-snooze-title",
                    class: "text-[15px] font-semibold text-text",
                    if kind == MenuKind::Remind {
                        "Custom reminder"
                    } else {
                        "Custom snooze"
                    }
                }
                div {
                    class: "segmented",
                    role: "group",
                    aria_label: "Schedule type",
                    button {
                        r#type: "button",
                        aria_pressed: mode() == CustomMode::Date,
                        onclick: move |_| choose(CustomMode::Date),
                        "Date and time"
                    }
                    button {
                        r#type: "button",
                        aria_pressed: mode() == CustomMode::Duration,
                        onclick: move |_| choose(CustomMode::Duration),
                        "Duration"
                    }
                }
                if mode() == CustomMode::Date {
                    div { class: "dialog-fields",
                        label { class: "dialog-field",
                            "Date"
                            input {
                                id: CUSTOM_FIRST_FIELD,
                                class: "dialog-input",
                                r#type: "date",
                                required: true,
                                min: "{today}",
                                initial_value: "{date}",
                                oninput: move |event| {
                                    date.set(event.value());
                                    error.set(None);
                                },
                            }
                        }
                        label { class: "dialog-field",
                            "Time"
                            input {
                                class: "dialog-input",
                                r#type: "time",
                                required: true,
                                initial_value: "{time}",
                                oninput: move |event| {
                                    time.set(event.value());
                                    error.set(None);
                                },
                            }
                        }
                    }
                } else {
                    div { class: "dialog-fields",
                        label { class: "dialog-field",
                            if kind == MenuKind::Remind {
                                "Remind in"
                            } else {
                                "Snooze for"
                            }
                            input {
                                class: "dialog-input",
                                r#type: "number",
                                min: "0",
                                step: "any",
                                required: true,
                                initial_value: "{amount}",
                                oninput: move |event| {
                                    amount.set(event.value());
                                    error.set(None);
                                },
                            }
                        }
                        label { class: "dialog-field",
                            "Unit"
                            select {
                                class: "dialog-input",
                                onchange: move |event| {
                                    if let Some(chosen) = DurationUnit::from_key(&event.value()) {
                                        unit.set(chosen);
                                    }
                                    error.set(None);
                                },
                                for choice in DurationUnit::ALL {
                                    option {
                                        value: choice.key(),
                                        selected: unit() == choice,
                                        {capitalized(choice.name(2))}
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(error) = error() {
                    p { class: "text-pr-closed", role: "alert", "{error}" }
                }
                div { class: "flex flex-wrap items-center gap-2",
                    button {
                        r#type: "button",
                        class: "btn-text mr-auto",
                        onclick: move |_| {
                            close();
                            app.settings.show(Some(Page::Snooze));
                        },
                        "Edit snooze options"
                    }
                    button {
                        r#type: "button",
                        class: "btn",
                        onclick: move |_| close(),
                        "Cancel"
                    }
                    button { r#type: "submit", class: "btn btn-primary", "{kind.label()}" }
                }
            }
        }
    }
}

fn capitalized(word: &str) -> String {
    let mut characters = word.chars();
    characters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(characters).collect()
    })
}
