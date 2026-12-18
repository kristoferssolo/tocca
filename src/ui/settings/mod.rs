//! The Settings screen, a dialog over the outline with one page per section,
//! as in t3code's settings: config.toml as rows with the label on the left
//! and the control on the right, each source's token, the snooze presets, and
//! the keybindings.
//!
//! Its state lives on [`AppState`], so a draft survives closing the screen
//! and a save that is still running when it closes still lands.

mod fields;
mod pages;
mod state;
#[cfg(test)]
mod tests;
mod tokens;

pub use crate::ui::settings::{
    pages::Page,
    state::{SettingsState, use_settings_state},
};
use crate::ui::{
    AppState,
    icons::{Glyph, Icon},
    settings::{fields::SettingsSection, pages::PageList, state::SaveState},
    shortcuts::editor::Keybindings,
    snooze::SnoozeOptions,
};
use dioxus::prelude::*;

/// The dialog, focused when it opens so Escape closes it
const SCREEN_ID: &str = "settings";
const TITLE_ID: &str = "settings-title";
const TIME_ZONES_ID: &str = "settings-time-zones";

/// The Settings screen, while it is open
#[component]
pub fn SettingsSlot() -> Element {
    let app = use_context::<AppState>();
    if !(app.settings.open)() {
        return rsx! {};
    }
    rsx! {
        SettingsScreen {}
    }
}

#[component]
fn SettingsScreen() -> Element {
    let app = use_context::<AppState>();
    let settings = app.settings;
    use_hook(move || {
        if settings.view.peek().is_none() {
            settings.load();
        }
    });
    let page = *settings.page.read();
    let view = settings.view.read();
    let general = use_memo(move || {
        settings
            .errors
            .read()
            .iter()
            .filter(|error| error.field.is_none())
            .map(|error| error.message.clone())
            .collect::<Vec<_>>()
    });
    rsx! {
        div {
            class: "settings-backdrop",
            "aria-hidden": "true",
            onclick: move |_| settings.close(),
        }
        div {
            id: SCREEN_ID,
            class: "settings fade-in",
            tabindex: "-1",
            role: "dialog",
            aria_modal: "true",
            aria_label: "Settings",
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    settings.close();
                }
            },
            PageList {}
            div { class: "settings-main",
                header { class: "flex items-center gap-2.5 py-2.5 pr-3 pl-[24px]",
                    h1 {
                        id: TITLE_ID,
                        class: "text-[15px] font-[620] text-text",
                        "{page.title()}"
                    }
                    if let (Page::Config(_), Some(view)) = (page, view.as_ref()) {
                        span {
                            class: "min-w-0 truncate font-mono text-xs text-muted",
                            title: "{view.path}",
                            "{view.path}"
                        }
                    }
                    button {
                        r#type: "button",
                        class: "btn-icon ml-auto",
                        "data-tip": "Close",
                        "data-tip-side": "bottom",
                        aria_label: "Close settings",
                        onclick: move |_| settings.close(),
                        Icon { glyph: Glyph::X }
                    }
                }
                if let Some(view) = view.as_ref() {
                    div {
                        class: "space-y-0.5 px-[24px] text-xs",
                        role: "status",
                        if view.revision.is_none() {
                            p { class: "text-text",
                                "No config file yet. Fill in the settings marked * under Sources and save to create it."
                            }
                        }
                        for line in view.restart.iter() {
                            p { key: "{line}", class: "text-text", "{line}" }
                        }
                        for line in general.read().iter() {
                            p { key: "{line}", class: "settings-error", "{line}" }
                        }
                    }
                    datalist { id: TIME_ZONES_ID,
                        for zone in view.time_zones.iter() {
                            option { key: "{zone}", value: "{zone}" }
                        }
                    }
                }
                // The list makes a new key remount the page, so it starts at
                // its top and keeps nothing of the page before it.
                for page in [page] {
                    div { key: "{page.title()}", class: "settings-page",
                        match (page, view.as_ref()) {
                            (Page::Snooze, _) => rsx! {
                                SnoozeOptions {}
                            },
                            (Page::Keybindings, _) => rsx! {
                                Keybindings {}
                            },
                            (Page::Config(section), Some(view)) => rsx! {
                                SettingsSection {
                                    section,
                                    database_path: view.database_path.clone(),
                                    token: section.service().map(|service| view.token(service)),
                                }
                            },
                            (Page::Config(_), None) => rsx! {
                                p { class: "px-1 py-6 text-muted", "Loading…" }
                            },
                        }
                    }
                }
                SaveBar {}
            }
        }
    }
}

/// A label and its hint on the left, the control and its problem on the
/// right
#[component]
fn Row(
    label: String,
    hint: Option<String>,
    control_id: Option<String>,
    /// Puts the control below the label at full width
    #[props(default)]
    wide: bool,
    children: Element,
) -> Element {
    rsx! {
        div { class: "settings-row", class: if wide { "settings-row-wide" },
            div { class: "min-w-0",
                if let Some(id) = control_id {
                    label { class: "settings-label", r#for: "{id}", "{label}" }
                } else {
                    p { class: "settings-label", "{label}" }
                }
                if let Some(hint) = hint {
                    p { class: "settings-hint", "{hint}" }
                }
            }
            div { class: "settings-control", {children} }
        }
    }
}

/// Save and Revert while the draft has changes, and what the last save did
#[component]
fn SaveBar() -> Element {
    let app = use_context::<AppState>();
    let settings = app.settings;
    // Reading the draft and view makes the bar follow every edit.
    let dirty = use_memo(move || {
        let _ = settings.draft.read();
        let _ = settings.view.read();
        settings.dirty()
    })();
    let broken = use_memo(move || {
        let _ = settings.view.read();
        settings.broken()
    })();
    let save = settings.save.read().clone();
    let problems = settings.errors.read().len();
    let attempted = *settings.attempted.read();
    let message = match &save {
        SaveState::Saving => Some(("Saving…".to_owned(), "text-muted")),
        SaveState::Saved(_) => Some(("Saved".to_owned(), "settings-ok")),
        SaveState::Changed => Some((
            "config.toml changed on disk, so nothing was saved".to_owned(),
            "settings-error",
        )),
        SaveState::Failed(message) => Some((message.clone(), "settings-error")),
        SaveState::Idle if attempted && problems > 0 => Some((
            if problems == 1 {
                "1 setting needs fixing".to_owned()
            } else {
                format!("{problems} settings need fixing")
            },
            "settings-error",
        )),
        SaveState::Idle if dirty => Some(("Unsaved changes".to_owned(), "text-muted")),
        SaveState::Idle => None,
    };
    if !dirty && !broken && message.is_none() {
        return rsx! {};
    }
    rsx! {
        div { class: "settings-bar",
            div { class: "flex items-center gap-2 pr-3 pl-[24px] text-xs",
                if let Some((text, class)) = message {
                    span { class: "min-w-0 truncate {class}", role: "status", "{text}" }
                }
                span { class: "ml-auto flex items-center gap-1.5",
                    if save == SaveState::Changed {
                        button {
                            r#type: "button",
                            class: "btn btn-small",
                            onclick: move |_| settings.reload(),
                            "Reload"
                        }
                    } else if dirty || broken {
                        if dirty {
                            button {
                                r#type: "button",
                                class: "btn btn-small",
                                disabled: save == SaveState::Saving,
                                onclick: move |_| settings.revert(),
                                "Revert"
                            }
                        }
                        button {
                            r#type: "button",
                            class: "btn btn-small btn-primary",
                            disabled: save == SaveState::Saving,
                            onclick: move |_| settings.save(&app),
                            "Save"
                        }
                    }
                }
            }
        }
    }
}
