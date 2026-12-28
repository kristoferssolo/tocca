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
                                    token: section.source().map(|source| view.token(source)),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::Source,
        settings::{Field, Section, SettingsForm, SettingsView, TokenState},
        ui::{
            settings::{
                fields::customized,
                state::{TokenNote, changed},
            },
            tests::Screen,
        },
    };
    use claims::{assert_none, assert_some};

    fn view(revision: Option<u64>, form: SettingsForm) -> SettingsView {
        SettingsView {
            form,
            revision,
            path: "/home/reader/.config/tocca/config.toml".to_owned(),
            database_path: "/home/reader/tocca.sqlite3".to_owned(),
            tokens: vec![
                (Source::Jira, TokenState::Set),
                (Source::GitHub, TokenState::Missing),
                (Source::Slack, TokenState::Missing),
            ],
            problems: Vec::new(),
            time_zones: vec!["Europe/Riga".to_owned()],
            restart: Vec::new(),
        }
    }

    #[rstest::rstest]
    #[case::untouched("In review ", "In review ", false)]
    #[case::spaces_typed(" 300 ", "300", false)]
    #[case::spaces_trimmed("In review", "In review ", true)]
    fn trimming_spaces_from_the_file_is_a_change(
        #[case] edited: &str,
        #[case] original: &str,
        #[case] expected: bool,
    ) {
        assert_eq!(changed(edited, original), expected);
    }

    #[test]
    fn changing_pages_or_closing_drops_token_drafts_while_keeping_edits() {
        let mut screen = Screen::start(Vec::new());
        screen.after(|state| {
            state
                .settings
                .loaded(view(Some(1), SettingsForm::default()), None);
            state.settings.go_to(Page::Config(Section::Jira));
            state
                .settings
                .edit(Field::JiraProjectPrefixes, "OPS".to_owned());
            let mut settings = state.settings;
            settings
                .token_drafts
                .write()
                .insert(Source::Jira, "fixture-token".to_owned());
        });

        screen.after(|state| state.settings.go_to(Page::Config(Section::GitHub)));
        assert!(screen.state.settings.token_drafts.peek().is_empty());
        assert_eq!(
            screen
                .state
                .settings
                .draft
                .peek()
                .get(Field::JiraProjectPrefixes),
            "OPS"
        );

        screen.after(|state| {
            let mut settings = state.settings;
            settings.replacing(Source::Jira, true);
            settings
                .token_drafts
                .write()
                .insert(Source::Jira, "fixture-token".to_owned());
            settings.close();
        });
        assert!(screen.state.settings.token_drafts.peek().is_empty());
    }

    #[test]
    fn a_fresh_read_keeps_edits_typed_meanwhile() {
        let mut screen = Screen::start(Vec::new());
        let mut form = SettingsForm::default();
        form.set(Field::PollInterval, "300".to_owned());
        form.set(Field::GitHubOrganization, "before".to_owned());
        screen.after(|state| {
            state.settings.loaded(view(Some(1), form.clone()), None);
        });
        let since = screen.state.settings.draft.peek().clone();

        screen.after(|state| {
            state.settings.edit(Field::PollInterval, "60".to_owned());
            form.set(Field::GitHubOrganization, "after".to_owned());
            state.settings.loaded(view(Some(2), form), Some(&since));
        });

        let draft = screen.state.settings.draft.peek().clone();
        assert_eq!(draft.get(Field::PollInterval), "60");
        assert_eq!(draft.get(Field::GitHubOrganization), "after");
    }

    #[test]
    fn editing_or_reverting_a_connection_setting_drops_its_test_result() {
        let mut screen = Screen::start(Vec::new());
        screen.after(|state| {
            let mut settings = state.settings;
            settings.loaded(view(Some(1), SettingsForm::default()), None);
            settings.tokens.write().insert(
                Source::Jira,
                TokenNote::Passed("Signed in as Reader".to_owned()),
            );
            settings.edit(Field::PollInterval, "60".to_owned());
        });
        assert_some!(screen.state.settings.tokens.peek().get(&Source::Jira));

        screen.after(|state| {
            state
                .settings
                .edit(Field::JiraSiteUrl, "https://other.example.test".to_owned());
        });
        assert_none!(screen.state.settings.tokens.peek().get(&Source::Jira));

        screen.after(|state| {
            let mut settings = state.settings;
            settings.tokens.write().insert(
                Source::Jira,
                TokenNote::Passed("Signed in as Reader".to_owned()),
            );
            settings.revert();
        });
        assert_none!(screen.state.settings.tokens.peek().get(&Source::Jira));
    }

    #[test]
    fn prompt_strips_default_placeholder_and_remounts_on_reload_or_revert() {
        let field = Field::StandupPrompt;
        let mut screen = Screen::start(Vec::new());
        screen.after(|state| {
            state
                .settings
                .loaded(view(Some(1), SettingsForm::default()), None);
        });
        let initial = *screen.state.settings.prompts.peek();

        assert_eq!(customized(field, format!("{}\n", field.placeholder())), "");
        assert_eq!(
            customized(field, "Keep it short.".to_owned()),
            "Keep it short."
        );

        let mut form = SettingsForm::default();
        form.set(field, "Keep it short.".to_owned());
        screen.after(|state| {
            state.settings.loaded(view(Some(2), form), None);
        });
        let after_load = *screen.state.settings.prompts.peek();
        assert_ne!(after_load, initial);

        screen.after(|state| {
            state.settings.edit(field, "Shorter.".to_owned());
            state.settings.revert();
        });
        assert_ne!(*screen.state.settings.prompts.peek(), after_load);
        assert_eq!(
            screen.state.settings.draft.peek().get(field),
            "Keep it short."
        );
    }
}
