//! The Settings screen, a dialog over the outline with one page per section,
//! as in t3code's settings: config.toml as rows with the label on the left
//! and the control on the right, each source's token, the snooze presets, and
//! the keybindings.
//!
//! Its state lives on [`AppState`], so a draft survives closing the screen
//! and a save that is still running when it closes still lands.

mod pages;

pub use crate::ui::settings::pages::Page;
use crate::{
    settings::{
        self as api, Field, FieldError, Kind, Provider, Saved, Section, Service, SettingsForm,
        SettingsView, TokenState,
    },
    ui::{
        AppState, TOAST_TIMER_SCRIPT, error_message,
        icons::{Glyph, Icon},
        settings::pages::PageList,
        shortcuts::editor::Keybindings,
        snooze::SnoozeOptions,
    },
};
use dioxus::{core::spawn_forever, prelude::*};
use std::collections::{HashMap, HashSet};

/// The dialog, focused when it opens so Escape closes it
const SCREEN_ID: &str = "settings";
const TITLE_ID: &str = "settings-title";
const TIME_ZONES_ID: &str = "settings-time-zones";

/// Focuses the element whose id it receives once it renders
const FOCUS_SCRIPT: &str = "const id = await dioxus.recv(); \
    const focus = (tries) => { const element = document.getElementById(id); \
    if (element) element.focus({ preventScroll: true }); \
    else if (tries > 0) requestAnimationFrame(() => focus(tries - 1)); }; \
    requestAnimationFrame(() => focus(10)); return true;";

const WEEKDAYS: [(&str, &str); 7] = [
    ("monday", "Mon"),
    ("tuesday", "Tue"),
    ("wednesday", "Wed"),
    ("thursday", "Thu"),
    ("friday", "Fri"),
    ("saturday", "Sat"),
    ("sunday", "Sun"),
];

/// What the last save did
#[derive(Debug, Clone, PartialEq, Eq)]
enum SaveState {
    Idle,
    Saving,
    /// Saved; the serial lets a newer save keep its own message
    Saved(u64),
    /// config.toml changed on disk, so nothing was written
    Changed,
    Failed(String),
}

/// A token request for one source, or its outcome
#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenNote {
    Saving,
    Testing,
    Passed(String),
    Failed(String),
}

/// The Settings screen's state
#[derive(Clone, Copy)]
pub struct SettingsState {
    pub open: Signal<bool>,
    /// The page on show, kept while the screen is closed
    page: Signal<Page>,
    /// config.toml as last read or saved, `None` until it loads
    view: Signal<Option<SettingsView>>,
    draft: Signal<SettingsForm>,
    /// Problems with the draft from the last check
    errors: Signal<Vec<FieldError>>,
    /// Fields the user changed, whose problems show before a save
    touched: Signal<HashSet<Field>>,
    /// A save was tried, so every problem shows
    attempted: Signal<bool>,
    save: Signal<SaveState>,
    /// Counts saves and checks, so an older answer never replaces a newer one
    serial: Signal<u64>,
    /// Counts reads of config.toml, apart from checks, so a check never
    /// drops a read; a save drops an older read
    reads: Signal<u64>,
    /// Counts reads and reverts that replaced the standup prompt, whose field
    /// the webview owns while the user types
    prompts: Signal<u64>,
    tokens: Signal<HashMap<Service, TokenNote>>,
    /// The new token being typed for each source whose Replace is open. It
    /// lives here, not in the row, so a store that finishes after the
    /// screen closes has somewhere to land.
    token_drafts: Signal<HashMap<Service, String>>,
}

/// Creates the screen's state, open at once when `open`
pub fn use_settings_state(open: bool) -> SettingsState {
    SettingsState {
        open: use_signal(|| open),
        page: use_signal(Page::default),
        view: use_signal(|| None),
        draft: use_signal(SettingsForm::default),
        errors: use_signal(Vec::new),
        touched: use_signal(HashSet::new),
        attempted: use_signal(|| false),
        save: use_signal(|| SaveState::Idle),
        serial: use_signal(|| 0),
        reads: use_signal(|| 0),
        prompts: use_signal(|| 0),
        tokens: use_signal(HashMap::new),
        token_drafts: use_signal(HashMap::new),
    }
}

impl SettingsState {
    /// Opens the screen, reading config.toml afresh unless the draft has
    /// changes. Without `page`, it shows the page it last showed.
    pub fn show(mut self, page: Option<Page>) {
        if let Some(page) = page {
            self.go_to(page);
        }
        if !*self.open.peek() {
            self.open.set(true);
        }
        if !self.dirty() {
            self.load();
        }
        spawn_forever(async move {
            let eval = document::eval(FOCUS_SCRIPT);
            let _ = eval.send(SCREEN_ID);
            let _ = eval.join::<bool>().await;
        });
    }

    /// Shows `page`, dropping any token being typed on the page it replaces
    fn go_to(mut self, page: Page) {
        if *self.page.peek() == page {
            return;
        }
        self.page.set(page);
        self.forget_typed_tokens();
    }

    /// Closes the screen, dropping any token being typed
    pub fn close(mut self) {
        if *self.open.peek() {
            self.open.set(false);
        }
        self.forget_typed_tokens();
    }

    /// Drops the tokens being typed. Their fields hold the text themselves,
    /// so a field that comes back starts empty
    fn forget_typed_tokens(mut self) {
        if !self.token_drafts.peek().is_empty() {
            self.token_drafts.write().clear();
        }
    }

    fn next_serial(mut self) -> u64 {
        let serial = self.serial.peek().wrapping_add(1);
        self.serial.set(serial);
        serial
    }

    fn next_read(mut self) -> u64 {
        let read = self.reads.peek().wrapping_add(1);
        self.reads.set(read);
        read
    }

    /// Reads config.toml and the token states, replacing the draft apart
    /// from edits typed while it reads
    fn load(mut self) {
        let read = self.next_read();
        let since = self.draft.peek().clone();
        spawn_forever(async move {
            let result = api::settings().await;
            if *self.reads.peek() != read {
                return;
            }
            match result {
                Ok(view) => self.loaded(view, Some(&since)),
                Err(error) => self.save.set(SaveState::Failed(error_message(&error))),
            }
        });
    }

    /// Shows `view`, its form becoming the draft. With `since`, the draft as
    /// it was when the view was asked for, fields edited after that keep
    /// their edits, so neither those edits nor changes made on disk to other
    /// fields are lost.
    fn loaded(mut self, view: SettingsView, since: Option<&SettingsForm>) {
        let previous = self.draft.peek().clone();
        let mut draft = view.form.clone();
        if let Some(since) = since {
            for field in Field::ALL {
                if previous.get(field) != since.get(field) {
                    draft.set(field, previous.get(field).to_owned());
                }
            }
        }
        for service in [Service::Jira, Service::GitHub, Service::Slack] {
            if service_fields(service)
                .any(|field| previous.get(field).trim() != draft.get(field).trim())
            {
                self.forget_test(service);
            }
        }
        if previous.get(Field::StandupPrompt) != draft.get(Field::StandupPrompt) {
            let replaced = self.prompts.peek().wrapping_add(1);
            self.prompts.set(replaced);
        }
        self.draft.set(draft);
        self.errors.set(view.problems.clone());
        self.attempted
            .set(view.revision.is_some() && !view.problems.is_empty());
        self.touched.write().clear();
        self.view.set(Some(view));
    }

    /// The draft differs from config.toml as last read
    fn dirty(self) -> bool {
        let view = self.view.peek();
        let Some(view) = view.as_ref() else {
            return false;
        };
        let draft = self.draft.peek();
        Field::ALL
            .into_iter()
            .any(|field| changed(draft.get(field), view.form.get(field)))
    }

    /// config.toml as last read has problems, which saving even an unchanged
    /// draft may fix, as it rewrites a value of the wrong type
    fn broken(self) -> bool {
        self.view
            .peek()
            .as_ref()
            .is_some_and(|view| view.revision.is_some() && !view.problems.is_empty())
    }

    /// A save or token store is running, and with it a backend restart, so
    /// the inbox waits for the new backend
    pub fn busy(self) -> bool {
        *self.save.read() == SaveState::Saving
            || self
                .tokens
                .read()
                .values()
                .any(|note| *note == TokenNote::Saving)
    }

    fn edit(mut self, field: Field, value: String) {
        self.draft.write().set(field, value);
        if let Some(service) = field.section().service() {
            self.forget_test(service);
        }
    }

    /// Drops the outcome of `service`'s connection test, which speaks only
    /// for the settings it ran with
    fn forget_test(mut self, service: Service) {
        let tested = matches!(
            self.tokens.peek().get(&service),
            Some(TokenNote::Passed(_) | TokenNote::Failed(_))
        );
        if tested {
            self.tokens.write().remove(&service);
        }
    }

    /// Marks `field` changed and checks the draft
    fn commit(mut self, field: Field) {
        self.touched.write().insert(field);
        let serial = self.next_serial();
        let draft = self.draft.peek().clone();
        spawn_forever(async move {
            let result = api::check_settings(draft).await;
            if *self.serial.peek() != serial {
                return;
            }
            if let Ok(errors) = result {
                self.errors.set(errors);
            }
        });
    }

    /// The problem to show beside `field`
    fn error(self, field: Field) -> Option<String> {
        if !*self.attempted.read() && !self.touched.read().contains(&field) {
            return None;
        }
        self.errors
            .read()
            .iter()
            .find(|error| error.field == Some(field))
            .map(|error| error.message.clone())
    }

    /// How many of the settings on `page` show a problem
    fn problems_on(self, page: Page) -> usize {
        let Page::Config(section) = page else {
            return 0;
        };
        section
            .fields()
            .filter(|field| self.error(*field).is_some())
            .count()
    }

    fn save(mut self, app: &AppState) {
        let app = *app;
        if *self.save.peek() == SaveState::Saving {
            return;
        }
        let Some(revision) = self.view.peek().as_ref().map(|view| view.revision) else {
            return;
        };
        self.attempted.set(true);
        self.save.set(SaveState::Saving);
        let serial = self.next_serial();
        // A read still running started before this save, so it is older.
        self.next_read();
        let draft = self.draft.peek().clone();
        let sent = draft.clone();
        spawn_forever(async move {
            match api::save_settings(revision, draft).await {
                Ok(Saved::Applied { view, inbox }) => {
                    app.receive(inbox);
                    // Edits made while it saved stay in the draft, unsaved.
                    self.loaded(*view, Some(&sent));
                    self.save.set(SaveState::Saved(serial));
                    let _ = document::eval(TOAST_TIMER_SCRIPT).join::<bool>().await;
                    if *self.save.peek() == SaveState::Saved(serial) {
                        self.save.set(SaveState::Idle);
                    }
                }
                Ok(Saved::Invalid(errors)) => {
                    self.errors.set(errors);
                    self.save.set(SaveState::Idle);
                }
                Ok(Saved::Changed) => self.save.set(SaveState::Changed),
                Err(error) => self.save.set(SaveState::Failed(error_message(&error))),
            }
        });
    }

    /// Puts the draft back to config.toml as last read
    fn revert(mut self) {
        let view = self.view.peek().clone();
        if let Some(view) = view {
            self.loaded(view, None);
        }
        self.save.set(SaveState::Idle);
    }

    /// Reads config.toml again after it changed on disk, dropping the draft
    fn reload(mut self) {
        self.save.set(SaveState::Idle);
        self.load();
    }

    /// Opens or closes the field for a new `service` token
    fn replacing(mut self, service: Service, open: bool) {
        if open {
            self.token_drafts.write().entry(service).or_default();
        } else {
            self.token_drafts.write().remove(&service);
        }
    }

    /// Stores the token typed for `service`
    fn store_token(mut self, app: &AppState, service: Service) {
        let app = *app;
        let Some(token) = self
            .token_drafts
            .peek()
            .get(&service)
            .map(|token| token.trim().to_owned())
            .filter(|token| !token.is_empty())
        else {
            return;
        };
        self.tokens.write().insert(service, TokenNote::Saving);
        spawn_forever(async move {
            match api::store_token(service, token).await {
                Ok(saved) => {
                    app.receive(saved.inbox);
                    self.tokens.write().remove(&service);
                    self.token_drafts.write().remove(&service);
                    if let Some(view) = self.view.write().as_mut() {
                        for (known, state) in &mut view.tokens {
                            if *known == service {
                                state.clone_from(&saved.state);
                            }
                        }
                    }
                }
                Err(error) => {
                    self.tokens
                        .write()
                        .insert(service, TokenNote::Failed(error_message(&error)));
                }
            }
        });
    }

    /// Signs in to `service` with the draft's connection settings
    ///
    /// An answer for settings edited since it was asked is dropped.
    fn test(mut self, service: Service) {
        self.tokens.write().insert(service, TokenNote::Testing);
        let draft = self.draft.peek().clone();
        let sent = draft.clone();
        spawn_forever(async move {
            let note = match api::test_connection(service, draft).await {
                Ok(message) => TokenNote::Passed(message),
                Err(error) => TokenNote::Failed(error_message(&error)),
            };
            if self.tokens.peek().get(&service) != Some(&TokenNote::Testing) {
                return;
            }
            let current = self.draft.peek().clone();
            let edited = service_fields(service)
                .any(|field| current.get(field).trim() != sent.get(field).trim());
            if edited {
                self.tokens.write().remove(&service);
            } else {
                self.tokens.write().insert(service, note);
            }
        });
    }
}

/// Whether the form text `edited` changes the setting shown as `original`.
/// Spaces typed around a value change nothing, as a save trims them, but
/// trimming spaces the file has does.
fn changed(edited: &str, original: &str) -> bool {
    edited != original && edited.trim() != original
}

/// The settings `service` connects with
fn service_fields(service: Service) -> impl Iterator<Item = Field> {
    Section::ALL
        .into_iter()
        .filter(move |section| section.service() == Some(service))
        .flat_map(Section::fields)
}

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
    let general = settings
        .errors
        .read()
        .iter()
        .filter(|error| error.field.is_none())
        .map(|error| error.message.clone())
        .collect::<Vec<_>>();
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
                        for line in general.iter() {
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

#[component]
fn SettingsSection(section: Section, database_path: String, token: Option<TokenState>) -> Element {
    let settings = use_context::<AppState>().settings;
    let provider = use_memo(move || {
        Provider::from_key(settings.draft.read().get(Field::StandupProvider)).unwrap_or_default()
    })();
    let fields = section
        .fields()
        .filter(move |field| field.provider().is_none_or(|only| only == provider));
    rsx! {
        section { aria_labelledby: TITLE_ID,
            if let (Some(service), Some(state)) = (section.service(), token) {
                TokenRow { service, state }
            }
            for field in fields {
                FieldRow {
                    key: "{field.key()}",
                    field,
                    read_only: (field.kind() == Kind::ReadOnly).then(|| database_path.clone()),
                }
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

#[component]
fn FieldRow(field: Field, read_only: Option<String>) -> Element {
    let app = use_context::<AppState>();
    let settings = app.settings;
    let value = use_memo(move || settings.draft.read().get(field).to_owned())();
    let error = settings.error(field);
    let id = format!("setting-{}", field.key().replace('.', "-"));
    let invalid = error.is_some();
    let label = if field.required() {
        format!("{} *", field.label())
    } else {
        field.label().to_owned()
    };
    let control = match (field.kind(), read_only) {
        (Kind::ReadOnly, Some(path)) => rsx! {
            span { class: "settings-value", title: "{path}", "{path}" }
        },
        (Kind::Toggle, _) => {
            let on = match value.as_str() {
                "" => field.placeholder() == "true",
                other => other == "true",
            };
            rsx! {
                button {
                    id: "{id}",
                    r#type: "button",
                    class: "switch",
                    role: "switch",
                    aria_checked: on,
                    onclick: move |_| {
                        settings.edit(field, (!on).to_string());
                        settings.commit(field);
                    },
                }
            }
        }
        (Kind::Weekdays, _) => {
            let shown = if value.trim().is_empty() {
                field.placeholder().to_owned()
            } else {
                value.to_lowercase()
            };
            let chosen = shown
                .split(',')
                .map(|day| day.trim().to_owned())
                .filter(|day| !day.is_empty())
                .collect::<HashSet<_>>();
            rsx! {
                div {
                    id: "{id}",
                    class: "weekdays",
                    role: "group",
                    aria_label: "{field.label()}",
                    aria_invalid: invalid,
                    for (day, short) in WEEKDAYS {
                        button {
                            key: "{day}",
                            r#type: "button",
                            aria_pressed: chosen.contains(day),
                            aria_label: "{day}",
                            onclick: {
                                let chosen = chosen.clone();
                                move |_| {
                                    let next = WEEKDAYS
                                        .iter()
                                        .map(|(name, _)| *name)
                                        .filter(|name| chosen.contains(*name) != (*name == day))
                                        .collect::<Vec<_>>();
                                    settings.edit(field, next.join(", "));
                                    settings.commit(field);
                                }
                            },
                            "{short}"
                        }
                    }
                }
            }
        }
        (Kind::Provider, _) => {
            let shown = if value.is_empty() {
                field.placeholder().to_owned()
            } else {
                value
            };
            rsx! {
                select {
                    id: "{id}",
                    class: "settings-input",
                    aria_invalid: invalid,
                    onchange: move |event| {
                        settings.edit(field, event.value());
                        settings.commit(field);
                    },
                    // A name typed into the file that tocca does not know
                    if Provider::from_key(&shown).is_none() {
                        option { value: "{shown}", selected: true, "{shown}" }
                    }
                    for provider in Provider::ALL {
                        option {
                            key: "{provider.key()}",
                            value: provider.key(),
                            selected: provider.key() == shown,
                            {provider.name()}
                        }
                    }
                }
            }
        }
        (Kind::Prompt, _) => rsx! {
            PromptInput { id: "{id}", field, invalid }
        },
        _ => rsx! {
            input {
                id: "{id}",
                class: "settings-input",
                r#type: "text",
                inputmode: if field.kind() == Kind::Number { "numeric" },
                list: if field.kind() == Kind::TimeZone { TIME_ZONES_ID },
                spellcheck: "false",
                autocomplete: "off",
                placeholder: field.placeholder(),
                aria_invalid: invalid,
                value: "{value}",
                oninput: move |event| settings.edit(field, event.value()),
                onchange: move |_| settings.commit(field),
            }
        },
    };
    rsx! {
        Row {
            label,
            hint: field.hint().map(str::to_owned),
            control_id: (field.kind() != Kind::ReadOnly).then(|| id.clone()),
            wide: field.kind() == Kind::Prompt,
            {control}
            if let Some(error) = error {
                p { class: "settings-error", role: "alert", "{error}" }
            }
        }
    }
}

/// A long text that starts from its default, so the user edits the default
/// rather than writing one from nothing. The default itself stays unset.
#[component]
fn PromptInput(id: String, field: Field, invalid: bool) -> Element {
    let settings = use_context::<AppState>().settings;
    let version = *settings.prompts.read();
    let shown = match settings.draft.peek().get(field) {
        "" => field.placeholder().to_owned(),
        text => text.to_owned(),
    };
    rsx! {
        // Writing each keystroke back can move the caret, so the text is set
        // only when the field mounts. The list makes a new key remount it.
        for version in [version] {
            textarea {
                key: "{version}",
                id: "{id}",
                class: "settings-input settings-prompt",
                spellcheck: "false",
                autocomplete: "off",
                placeholder: field.placeholder(),
                aria_invalid: invalid,
                initial_value: "{shown}",
                oninput: move |event| settings.edit(field, customized(field, event.value())),
                onchange: move |_| settings.commit(field),
            }
        }
    }
}

/// The form text for `text`, empty when it is only the default of `field`
fn customized(field: Field, text: String) -> String {
    if text.trim() == field.placeholder() {
        String::new()
    } else {
        text
    }
}

/// Whether `service`'s token is set, Replace, and Test connection. The
/// token is never shown; Replace takes a new one.
#[component]
fn TokenRow(service: Service, state: TokenState) -> Element {
    let app = use_context::<AppState>();
    let settings = app.settings;
    let mut drafts = settings.token_drafts;
    // Let the webview own the password field. Writing each keystroke back
    // across the desktop bridge can overwrite the next one.
    let can_save = use_memo(move || {
        drafts
            .read()
            .get(&service)
            .map(|value| !value.trim().is_empty())
    })();
    let note = use_memo(move || settings.tokens.read().get(&service).cloned())();
    let busy = matches!(note, Some(TokenNote::Saving | TokenNote::Testing));
    let id = format!("token-{}", service.name().to_lowercase());
    let (status, replace) = match &state {
        TokenState::Set => ("Set", "Replace"),
        TokenState::Missing => ("Not set", "Add"),
        TokenState::Unreadable(_) => ("Unreadable", "Replace"),
    };
    rsx! {
        Row {
            label: service.token_label().to_owned(),
            hint: None,
            control_id: can_save.map(|_| id.clone()),
            if let Some(valid) = can_save {
                form {
                    class: "flex items-center gap-1.5",
                    onsubmit: move |event| {
                        event.prevent_default();
                        settings.store_token(&app, service);
                    },
                    input {
                        id: "{id}",
                        class: "settings-input",
                        r#type: "password",
                        autocomplete: "off",
                        spellcheck: "false",
                        autofocus: true,
                        placeholder: "Paste the {service.name()} token",
                        oninput: move |event| {
                            drafts.write().insert(service, event.value());
                        },
                        onkeydown: move |event| {
                            if event.key() == Key::Escape {
                                event.stop_propagation();
                                settings.replacing(service, false);
                            }
                        },
                    }
                    button {
                        r#type: "submit",
                        class: "btn btn-small btn-primary",
                        disabled: busy || !valid,
                        "Save"
                    }
                    button {
                        r#type: "button",
                        class: "btn btn-small",
                        onclick: move |_| settings.replacing(service, false),
                        "Cancel"
                    }
                }
            } else {
                div { class: "flex items-center gap-1.5",
                    span {
                        class: "mr-auto",
                        class: if state == TokenState::Set { "text-text" } else { "text-muted" },
                        "{status}"
                    }
                    button {
                        r#type: "button",
                        class: "btn btn-small",
                        onclick: move |_| settings.replacing(service, true),
                        "{replace}"
                    }
                    button {
                        r#type: "button",
                        class: "btn btn-small",
                        disabled: busy || state != TokenState::Set,
                        onclick: move |_| settings.test(service),
                        if note == Some(TokenNote::Testing) {
                            "Testing…"
                        } else {
                            "Test connection"
                        }
                    }
                }
            }
            if let TokenState::Unreadable(reason) = &state {
                p { class: "settings-error", "{reason}" }
            }
            match &note {
                Some(TokenNote::Saving) => rsx! {
                    p { class: "settings-hint", role: "status", "Saving…" }
                },
                Some(TokenNote::Passed(message)) => rsx! {
                    p { class: "settings-ok", role: "status", "{message}" }
                },
                Some(TokenNote::Failed(message)) => rsx! {
                    p { class: "settings-error", role: "alert", "{message}" }
                },
                Some(TokenNote::Testing) | None => rsx! {},
            }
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
    use crate::{api::Inbox, ui::use_app_state};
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
