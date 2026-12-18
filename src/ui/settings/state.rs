//! Reactive state and server actions for the Settings screen: loading,
//! validating, saving, reverting, and managing per-service tokens.

use crate::{
    settings::{
        self as api, Field, FieldError, Saved, Section, Service, SettingsForm, SettingsView,
    },
    ui::{
        AppState, TOAST_TIMER_SCRIPT, error_message,
        settings::{SCREEN_ID, pages::Page},
    },
};
use dioxus::{core::spawn_forever, prelude::*};
use std::collections::{HashMap, HashSet};

/// Focuses the element whose id it receives once it renders
const FOCUS_SCRIPT: &str = "const id = await dioxus.recv(); \
    const focus = (tries) => { const element = document.getElementById(id); \
    if (element) element.focus({ preventScroll: true }); \
    else if (tries > 0) requestAnimationFrame(() => focus(tries - 1)); }; \
    requestAnimationFrame(() => focus(10)); return true;";

/// What the last save did
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SaveState {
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
pub(super) enum TokenNote {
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
    pub(super) page: Signal<Page>,
    /// config.toml as last read or saved, `None` until it loads
    pub(super) view: Signal<Option<SettingsView>>,
    pub(super) draft: Signal<SettingsForm>,
    /// Problems with the draft from the last check
    pub(super) errors: Signal<Vec<FieldError>>,
    /// Fields the user changed, whose problems show before a save
    touched: Signal<HashSet<Field>>,
    /// A save was tried, so every problem shows
    pub(super) attempted: Signal<bool>,
    pub(super) save: Signal<SaveState>,
    /// Counts saves and checks, so an older answer never replaces a newer one
    serial: Signal<u64>,
    /// Counts reads of config.toml, apart from checks, so a check never
    /// drops a read; a save drops an older read
    reads: Signal<u64>,
    /// Counts reads and reverts that replaced the standup prompt, whose field
    /// the webview owns while the user types
    pub(super) prompts: Signal<u64>,
    pub(super) tokens: Signal<HashMap<Service, TokenNote>>,
    /// The new token being typed for each source whose Replace is open. It
    /// lives here, not in the row, so a store that finishes after the
    /// screen closes has somewhere to land.
    pub(super) token_drafts: Signal<HashMap<Service, String>>,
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
    pub(super) fn go_to(mut self, page: Page) {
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
    pub(super) fn load(mut self) {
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
    pub(super) fn loaded(mut self, view: SettingsView, since: Option<&SettingsForm>) {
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
    pub(super) fn dirty(self) -> bool {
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
    pub(super) fn broken(self) -> bool {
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

    pub(super) fn edit(mut self, field: Field, value: String) {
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
    pub(super) fn commit(mut self, field: Field) {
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
    pub(super) fn error(self, field: Field) -> Option<String> {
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
    pub(super) fn problems_on(self, page: Page) -> usize {
        let Page::Config(section) = page else {
            return 0;
        };
        section
            .fields()
            .filter(|field| self.error(*field).is_some())
            .count()
    }

    pub(super) fn save(mut self, app: &AppState) {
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
    pub(super) fn revert(mut self) {
        let view = self.view.peek().clone();
        if let Some(view) = view {
            self.loaded(view, None);
        }
        self.save.set(SaveState::Idle);
    }

    /// Reads config.toml again after it changed on disk, dropping the draft
    pub(super) fn reload(mut self) {
        self.save.set(SaveState::Idle);
        self.load();
    }

    /// Opens or closes the field for a new `service` token
    pub(super) fn replacing(mut self, service: Service, open: bool) {
        if open {
            self.token_drafts.write().entry(service).or_default();
        } else {
            self.token_drafts.write().remove(&service);
        }
    }

    /// Stores the token typed for `service`
    pub(super) fn store_token(mut self, app: &AppState, service: Service) {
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
    pub(super) fn test(mut self, service: Service) {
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
pub(super) fn changed(edited: &str, original: &str) -> bool {
    edited != original && edited.trim() != original
}

/// The settings `service` connects with
fn service_fields(service: Service) -> impl Iterator<Item = Field> {
    Section::ALL
        .into_iter()
        .filter(move |section| section.service() == Some(service))
        .flat_map(Section::fields)
}
