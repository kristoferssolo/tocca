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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::Inbox,
        settings::{
            Field, FieldError, Kind, Provider, Section, Service, SettingsForm, SettingsView,
            TokenState,
        },
        ui::{
            settings::{
                fields::customized,
                state::{TokenNote, changed},
            },
            use_app_state,
        },
    };
    use dioxus::core::NoOpMutations;
    use std::{cell::RefCell, rc::Rc, sync::Arc};

    #[derive(Clone)]
    struct HarnessProps {
        handle: Rc<RefCell<Option<AppState>>>,
    }

    impl PartialEq for HarnessProps {
        fn eq(&self, other: &Self) -> bool {
            Rc::ptr_eq(&self.handle, &other.handle)
        }
    }

    /// The screen, mounted once a view is set so it never asks the server
    #[allow(non_snake_case)]
    fn Harness(props: HarnessProps) -> Element {
        let HarnessProps { handle } = props;
        let state = use_app_state(Inbox {
            threads: Arc::from(Vec::new()),
            ..Inbox::default()
        });
        *handle.borrow_mut() = Some(state);
        if state.settings.view.read().is_none() {
            return rsx! {};
        }
        rsx! {
            SettingsScreen {}
        }
    }

    struct Screen {
        vdom: VirtualDom,
        state: AppState,
    }

    impl Screen {
        fn new() -> Self {
            let handle = Rc::new(RefCell::new(None));
            let mut vdom = VirtualDom::new_with_props(
                Harness,
                HarnessProps {
                    handle: Rc::clone(&handle),
                },
            );
            vdom.rebuild_in_place();
            let state = handle.borrow().expect("state initialized");
            Self { vdom, state }
        }

        fn after(&mut self, change: impl FnOnce(SettingsState)) -> String {
            let settings = self.state.settings;
            self.vdom.in_runtime(|| change(settings));
            self.vdom.render_immediate(&mut NoOpMutations);
            dioxus::ssr::render(&self.vdom)
        }

        fn open(&mut self, section: Section) -> String {
            self.after(|settings| settings.go_to(Page::Config(section)))
        }
    }

    fn view(revision: Option<u64>, form: SettingsForm, problems: Vec<FieldError>) -> SettingsView {
        SettingsView {
            form,
            revision,
            path: "/home/reader/.config/tocca/config.toml".to_owned(),
            database_path: "/home/reader/tocca.sqlite3".to_owned(),
            tokens: vec![
                (Service::Jira, TokenState::Set),
                (Service::GitHub, TokenState::Missing),
                (
                    Service::Slack,
                    TokenState::Unreadable("Keychain is locked".to_owned()),
                ),
            ],
            problems,
            time_zones: vec!["Europe/Riga".to_owned()],
            restart: Vec::new(),
        }
    }

    #[test]
    fn a_first_run_lists_every_setting_with_its_default() {
        let mut screen = Screen::new();
        let html = screen.after(|settings| {
            settings.loaded(view(None, SettingsForm::default(), Vec::new()), None);
        });

        assert!(html.contains("No config file yet"), "{html}");
        assert!(html.contains("/home/reader/tocca.sqlite3"), "{html}");
        for section in Section::ALL {
            let html = screen.open(section);
            assert!(
                html.contains(&format!(">{}</h1>", section.title())),
                "{html}"
            );
            for field in section.fields() {
                if field.kind() != Kind::ReadOnly
                    && field.kind() != Kind::Toggle
                    && field.kind() != Kind::Weekdays
                    && field.kind() != Kind::Provider
                    && field.kind() != Kind::Prompt
                    && field.provider().is_none_or(|only| only == Provider::Claude)
                {
                    assert!(
                        html.contains(&format!(r#"placeholder="{}""#, field.placeholder())),
                        "{field:?} in {html}"
                    );
                }
            }
            assert!(!html.contains("role=\"alert\""), "{html}");
            assert!(!html.contains(">Save<"), "nothing to save yet: {html}");
        }
        assert!(screen.open(Section::Jira).contains("Site URL *"));
        // Monday and Thursday are the default standup days.
        let html = screen.open(Section::Standup);
        assert_eq!(html.matches("aria-pressed=true").count(), 2, "{html}");
    }

    #[test]
    fn the_list_reaches_every_page_and_marks_the_one_on_show() {
        let mut screen = Screen::new();
        screen.after(|settings| {
            settings.loaded(view(Some(1), SettingsForm::default(), Vec::new()), None);
        });
        let pages = Page::APP.into_iter().chain(Page::SOURCES);
        assert!(
            Section::ALL
                .into_iter()
                .all(|section| pages.clone().any(|page| page == Page::Config(section)))
        );
        for page in pages {
            let html = screen.after(|settings| settings.go_to(page));
            assert!(html.contains(&format!(">{}</h1>", page.title())), "{html}");
            assert_eq!(
                html.matches(r#"aria-current="page""#).count(),
                1,
                "{page:?} in {html}"
            );
        }
    }

    #[test]
    fn a_problem_on_another_page_counts_in_the_list() {
        let mut screen = Screen::new();
        let problems = [Field::GitHubLogin, Field::GitHubOrganization]
            .map(|field| FieldError {
                field: Some(field),
                message: "Required setting is missing".to_owned(),
            })
            .to_vec();
        let html = screen.after(|settings| {
            settings.loaded(view(Some(1), SettingsForm::default(), problems), None);
        });

        assert!(!html.contains("Required setting is missing"), "{html}");
        assert_eq!(html.matches(" to fix<").count(), 1, "{html}");
        assert!(html.contains("2 settings need fixing"), "{html}");
        let html = screen.open(Section::GitHub);
        assert_eq!(
            html.matches("Required setting is missing").count(),
            2,
            "{html}"
        );
    }

    #[test]
    fn changing_pages_keeps_edits_but_drops_a_token_being_typed() {
        let mut screen = Screen::new();
        screen.after(|settings| {
            settings.loaded(view(Some(1), SettingsForm::default(), Vec::new()), None);
        });
        screen.open(Section::Jira);
        let typing = screen.after(|mut settings| {
            settings.edit(Field::JiraProjectPrefixes, "OPS".to_owned());
            settings
                .token_drafts
                .write()
                .insert(Service::Jira, "fixture-token".to_owned());
        });
        assert!(typing.contains(r#"type="password""#), "{typing}");

        let github = screen.open(Section::GitHub);
        assert!(!github.contains(r#"type="password""#), "{github}");
        assert!(github.contains("Unsaved changes"), "{github}");
        assert!(screen.state.settings.token_drafts.peek().is_empty());

        let jira = screen.open(Section::Jira);
        assert!(!jira.contains(r#"type="password""#), "{jira}");
        assert!(jira.contains(r#"value="OPS""#), "{jira}");
    }

    #[test]
    fn choosing_a_provider_shows_its_own_settings() {
        let mut screen = Screen::new();
        screen.after(|settings| settings.go_to(Page::Config(Section::Standup)));
        let mut form = SettingsForm::default();
        form.set(Field::StandupModel, "haiku".to_owned());
        let html = screen.after(|settings| {
            settings.loaded(view(Some(1), form, Vec::new()), None);
        });
        assert!(html.contains("Claude CLI"), "{html}");
        assert!(html.contains(r#"value="haiku""#), "{html}");
        assert!(!html.contains("Codex CLI"), "{html}");

        let html = screen.after(|settings| {
            settings.edit(Field::StandupProvider, "codex".to_owned());
        });
        assert!(html.contains("Codex CLI"), "{html}");
        assert!(html.contains(r#"placeholder="Codex default""#), "{html}");
        assert!(!html.contains("Claude CLI"), "{html}");
        assert!(!html.contains("haiku"), "{html}");
    }

    #[test]
    fn the_prompt_starts_from_its_default_and_follows_a_revert() {
        let field = Field::StandupPrompt;
        let default_start = "Write what I";
        let mut screen = Screen::new();
        screen.after(|settings| settings.go_to(Page::Config(Section::Standup)));
        let html = screen.after(|settings| {
            settings.loaded(view(Some(1), SettingsForm::default(), Vec::new()), None);
        });
        assert!(
            html.contains(&format!(r#"initial_value="{default_start}"#)),
            "{html}"
        );

        // Typing must not write the text back into the field.
        let typed = screen.after(|settings| {
            settings.edit(field, customized(field, "Keep it short.".to_owned()));
        });
        assert!(typed.contains("Unsaved changes"), "{typed}");
        assert!(!typed.contains("Keep it short."), "{typed}");

        let restored = screen.after(|settings| {
            let text = format!("{}\n", field.placeholder());
            settings.edit(field, customized(field, text));
        });
        assert!(!restored.contains(">Save<"), "{restored}");

        let mut form = SettingsForm::default();
        form.set(field, "Keep it short.".to_owned());
        let read = screen.after(|settings| {
            settings.loaded(view(Some(2), form, Vec::new()), None);
        });
        assert!(read.contains(r#"initial_value="Keep it short.""#), "{read}");

        let before = *screen.state.settings.prompts.peek();
        screen.after(|settings| settings.edit(field, "Shorter.".to_owned()));
        let reverted = screen.after(SettingsState::revert);
        assert!(
            reverted.contains(r#"initial_value="Keep it short.""#),
            "{reverted}"
        );
        assert_ne!(*screen.state.settings.prompts.peek(), before);
    }

    #[rstest::rstest]
    #[case::set(Section::Jira, ">Set<", ">Replace<", true)]
    #[case::missing(Section::GitHub, ">Not set<", ">Add<", false)]
    #[case::unreadable(Section::Slack, "Keychain is locked", ">Replace<", false)]
    fn tokens_show_only_whether_they_are_set(
        #[case] section: Section,
        #[case] status: &str,
        #[case] action: &str,
        #[case] testable: bool,
    ) {
        let mut screen = Screen::new();
        screen.after(|settings| {
            settings.loaded(view(Some(1), SettingsForm::default(), Vec::new()), None);
        });
        let html = screen.open(section);

        assert!(html.contains(status), "{html}");
        assert!(html.contains(action), "{html}");
        assert_eq!(html.matches(">Test connection<").count(), 1, "{html}");
        assert_eq!(!html.contains("disabled=true"), testable, "{html}");
        assert!(!html.contains(r#"type="password""#), "{html}");
    }

    #[test]
    fn problems_in_the_file_show_beside_their_settings() {
        let mut screen = Screen::new();
        screen.after(|settings| settings.go_to(Page::Config(Section::Jira)));
        let problems = vec![
            FieldError {
                field: Some(Field::JiraSiteUrl),
                message: "Required setting is missing".to_owned(),
            },
            FieldError {
                field: None,
                message: "slack.token: unknown setting".to_owned(),
            },
        ];
        let html = screen.after(|settings| {
            settings.loaded(view(Some(1), SettingsForm::default(), problems), None);
        });

        assert!(html.contains("Required setting is missing"), "{html}");
        assert!(html.contains("slack.token: unknown setting"), "{html}");
        assert!(html.contains("aria-invalid=true"), "{html}");
        assert!(html.contains("2 settings need fixing"), "{html}");
        // Saving as it stands may fix a value of the wrong type.
        assert!(html.contains(">Save<"), "{html}");
        assert!(!html.contains(">Revert<"), "{html}");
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
    fn closing_the_screen_drops_a_token_being_typed() {
        let mut screen = Screen::new();
        screen.after(|settings| settings.go_to(Page::Config(Section::Jira)));
        screen.after(|settings| {
            settings.loaded(view(Some(1), SettingsForm::default(), Vec::new()), None);
        });

        let typing = screen.after(|mut settings| {
            settings.replacing(Service::Jira, true);
            settings
                .token_drafts
                .write()
                .insert(Service::Jira, "fixture-token".to_owned());
        });
        assert!(typing.contains(r#"type="password""#), "{typing}");
        assert!(
            !typing.contains("fixture-token"),
            "the draft must stay out of the markup"
        );

        let closed = screen.after(SettingsState::close);
        assert!(!closed.contains(r#"type="password""#), "{closed}");
        assert!(closed.contains(">Replace<"), "{closed}");
        assert!(screen.state.settings.token_drafts.peek().is_empty());
    }

    #[test]
    fn a_fresh_read_keeps_edits_typed_meanwhile() {
        let mut screen = Screen::new();
        let mut form = SettingsForm::default();
        form.set(Field::PollInterval, "300".to_owned());
        form.set(Field::GitHubOrganization, "before".to_owned());
        screen.after(|settings| settings.loaded(view(Some(1), form.clone(), Vec::new()), None));
        let since = screen.state.settings.draft.peek().clone();

        // Typed while the file was read again, and changed on disk meanwhile
        screen.after(|settings| settings.edit(Field::PollInterval, "60".to_owned()));
        form.set(Field::GitHubOrganization, "after".to_owned());
        let html = screen.after(|settings| {
            settings.loaded(view(Some(2), form, Vec::new()), Some(&since));
        });

        let draft = screen.state.settings.draft.peek().clone();
        assert_eq!(draft.get(Field::PollInterval), "60");
        assert_eq!(draft.get(Field::GitHubOrganization), "after");
        assert!(html.contains("Unsaved changes"), "{html}");
    }

    #[test]
    fn reverting_a_tested_setting_drops_its_test_result() {
        let mut screen = Screen::new();
        screen.after(|settings| settings.go_to(Page::Config(Section::GitHub)));
        let mut form = SettingsForm::default();
        form.set(Field::GitHubLogin, "reader".to_owned());
        screen.after(|settings| settings.loaded(view(Some(1), form, Vec::new()), None));
        let tested = screen.after(|mut settings| {
            settings.edit(Field::GitHubLogin, "other".to_owned());
            settings.tokens.write().insert(
                Service::GitHub,
                TokenNote::Passed("Signed in as other".to_owned()),
            );
        });
        assert!(tested.contains("Signed in as other"), "{tested}");

        let html = screen.after(SettingsState::revert);

        assert!(!html.contains("Signed in as other"), "{html}");
    }

    #[test]
    fn editing_a_connection_setting_drops_its_test_result() {
        let mut screen = Screen::new();
        screen.after(|settings| settings.go_to(Page::Config(Section::Jira)));
        screen.after(|mut settings| {
            settings.loaded(view(Some(1), SettingsForm::default(), Vec::new()), None);
            settings.tokens.write().insert(
                Service::Jira,
                TokenNote::Passed("Signed in as Reader".to_owned()),
            );
        });

        let other = screen.after(|settings| settings.edit(Field::PollInterval, "60".to_owned()));
        assert!(other.contains("Signed in as Reader"), "{other}");

        let edited = screen.after(|settings| {
            settings.edit(Field::JiraSiteUrl, "https://other.example.test".to_owned());
        });
        assert!(!edited.contains("Signed in as Reader"), "{edited}");
    }

    #[test]
    fn edits_offer_save_and_revert_puts_the_file_back() {
        let mut screen = Screen::new();
        let mut form = SettingsForm::default();
        form.set(Field::PollInterval, "300".to_owned());
        screen.after(|settings| settings.loaded(view(Some(1), form, Vec::new()), None));

        let edited = screen.after(|settings| settings.edit(Field::PollInterval, "60".to_owned()));
        assert!(edited.contains("Unsaved changes"), "{edited}");
        assert!(edited.contains(">Save<"), "{edited}");
        assert!(edited.contains(r#"value="60""#), "{edited}");

        // Only surrounding whitespace differs, so nothing is unsaved.
        let same = screen.after(|settings| settings.edit(Field::PollInterval, " 300 ".to_owned()));
        assert!(!same.contains(">Save<"), "{same}");

        screen.after(|settings| settings.edit(Field::PollInterval, "60".to_owned()));
        let reverted = screen.after(SettingsState::revert);
        assert!(!reverted.contains(">Save<"), "{reverted}");
        assert!(reverted.contains(r#"value="300""#), "{reverted}");
    }
}
