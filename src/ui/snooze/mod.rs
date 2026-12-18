//! Snoozing an item: the menu of presets off each snooze button, the custom
//! snooze dialog, and the editor for the presets in Settings. Behavior and
//! copy follow t3code's snooze menu, `CustomSnoozeDialog`, and snooze options
//! setting; [`presets`] holds the ported time logic and its license. The same
//! menu and dialog set the reminder of an item waiting on someone else.

pub mod presets;

use crate::{
    domain::ThreadId,
    ui::{
        AppState, FOCUS_AFTER_RENDER_SCRIPT, PRESETS_KEY,
        icons::{Glyph, Icon},
        save_storage, send_eval,
        settings::Page,
        shortcuts::{self, keymap::Command},
        view,
    },
};
use dioxus::prelude::*;
use jiff::{SignedDuration, Timestamp, ZonedDateTime, tz::TimeZone};
use presets::{
    CustomSnooze, DEFAULT_PRESETS, DurationUnit, MAX_PRESET_MINUTES, MAX_PRESETS, PresetDay,
    RowPreview, SnoozeOption, SnoozePreset, TimeOfDay,
};
use std::{iter, rc::Rc};

/// The custom snooze dialog's first field, focused when it opens
const CUSTOM_FIRST_FIELD: &str = "custom-snooze-date";

fn local_now() -> ZonedDateTime {
    Timestamp::now().to_zoned_datetime(TimeZone::system())
}

impl AppState {
    /// Hides item `id` until `until` and offers Undo.
    fn snooze(self, id: ThreadId, until: Timestamp) {
        let text = presets::snoozed_text(until, &local_now());
        let returns = (!presets::is_indefinite(until)).then_some(view::SNOOZE_RETURNS);
        self.mark(crate::api::snooze(id.clone(), until), id, text, returns);
    }

    /// Puts item `id` in Waiting, to come back at `remind_at` unless someone
    /// responds first, and offers Undo.
    pub(super) fn wait(self, id: ThreadId, remind_at: Option<Timestamp>) {
        let text = remind_at.map_or_else(
            || {
                let title = self
                    .inbox
                    .peek()
                    .threads
                    .iter()
                    .find(|thread| thread.id == id)
                    .map_or_else(|| "thread".to_owned(), |thread| thread.title.clone());
                format!("Waiting on {title}")
            },
            |remind_at| presets::reminder_text(remind_at, &local_now()),
        );
        let returns = Some(view::WAIT_RETURNS);
        self.mark(crate::api::wait(id.clone(), remind_at), id, text, returns);
    }

    /// Snoozes item `id`, or sets its reminder for `kind`, with the option
    /// `picked` from the menu `shown`.
    fn snooze_with(mut self, id: ThreadId, kind: MenuKind, shown: &[SnoozeOption], picked: &str) {
        let presets = self.snooze_presets.peek().clone();
        match (presets::pick(shown, picked, &presets, &local_now()), kind) {
            (Some(option), MenuKind::Snooze) => self.snooze(id, option.until),
            (Some(option), MenuKind::Remind) => self.wait(id, Some(option.until)),
            (None, _) => self.notice.set(Some(
                "That time has passed. Choose another time.".to_owned(),
            )),
        }
        self.close_snooze_menu();
    }

    /// Opens the snooze menu `menu` with its first preset focused, or closes
    /// it when it is open. Only one menu is open at a time.
    pub(super) fn toggle_snooze_menu(mut self, menu: String) {
        if self.snooze_menu.peek().as_deref() == Some(menu.as_str()) {
            self.close_snooze_menu();
            return;
        }
        let first = format!("{menu}-0");
        self.snooze_menu.set(Some(menu));
        shortcuts::focus(first);
    }

    pub(super) fn close_snooze_menu(mut self) {
        if self.snooze_menu.peek().is_some() {
            self.snooze_menu.set(None);
        }
        self.shortcuts.forget_successor();
    }

    fn open_custom_snooze(mut self, id: ThreadId, kind: MenuKind) {
        self.snooze_menu.set(None);
        self.custom_snooze.set(Some((id, kind)));
        send_eval(FOCUS_AFTER_RENDER_SCRIPT, CUSTOM_FIRST_FIELD);
    }

    /// Replaces the snooze presets and saves them in the webview.
    fn set_snooze_presets(mut self, presets: Vec<SnoozePreset>) {
        self.snooze_presets.set(presets.clone());
        save_storage(PRESETS_KEY, presets);
    }
}

/// What a snooze menu, or the custom dialog it opens, sets
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MenuKind {
    /// Hides the item until the chosen time
    #[default]
    Snooze,
    /// Waits on someone else, and brings the item back at the chosen time
    /// unless they respond first
    Remind,
}

impl MenuKind {
    const fn label(self) -> &'static str {
        match self {
            Self::Snooze => "Snooze",
            Self::Remind => "Remind",
        }
    }

    /// Waiting items show both buttons side by side, so each has its own icon
    const fn glyph(self) -> Glyph {
        match self {
            Self::Snooze => Glyph::Clock,
            Self::Remind => Glyph::Bell,
        }
    }
}

/// A snooze button that opens the menu of presets, soonest first, then
/// Custom…. Opening it focuses the first preset, so Enter or one more click
/// snoozes with it. `labelled` shows `Snooze` beside the icon.
///
/// As a [`MenuKind::Remind`] button it sets the item's wait reminder
/// instead: Indefinitely gives way to No reminder, listed while `reminder`
/// is set.
#[component]
pub fn SnoozeMenu(
    id: ThreadId,
    menu_id: String,
    labelled: bool,
    #[props(default)] kind: MenuKind,
    #[props(default)] reminder: Option<Timestamp>,
) -> Element {
    let app = use_context::<AppState>();
    let open_for = menu_id.clone();
    let open = use_memo(move || app.snooze_menu.read().as_deref() == Some(open_for.as_str()))();
    let toggle_for = menu_id.clone();
    let label = kind.label();
    let tip = app.shortcuts.tip(label, Command::Snooze);
    rsx! {
        span { class: "snooze-anchor",
            button {
                r#type: "button",
                id: "{menu_id}-trigger",
                class: if labelled { "btn-icon btn-label" } else { "btn-icon" },
                "data-tip": (!labelled).then_some(tip),
                "data-open": if open { "" },
                aria_label: (!labelled).then_some(label),
                aria_haspopup: "menu",
                aria_expanded: open,
                onclick: move |_| app.toggle_snooze_menu(toggle_for.clone()),
                Icon { glyph: kind.glyph() }
                if labelled {
                    "{label}"
                }
            }
            if open {
                SnoozeMenuPopup {
                    id,
                    menu_id: menu_id.clone(),
                    kind,
                    clearable: reminder.is_some(),
                }
            }
        }
    }
}

/// The open menu. It resolves the presets when it opens, so each opening
/// reads the clock afresh. Arrow keys, Home, and End move between rows;
/// Escape closes it and returns to the button; a click outside closes it.
///
/// `trigger` is the button it opens from, when that is not the menu's own.
#[component]
pub fn SnoozeMenuPopup(
    id: ThreadId,
    menu_id: String,
    kind: MenuKind,
    clearable: bool,
    #[props(default)] trigger: Option<String>,
) -> Element {
    let app = use_context::<AppState>();
    let trigger: Rc<str> = trigger
        .unwrap_or_else(|| format!("{menu_id}-trigger"))
        .into();
    let shown: Rc<[SnoozeOption]> = use_hook(|| {
        let mut options = presets::resolve_all(&app.snooze_presets.peek(), &local_now());
        if kind == MenuKind::Remind {
            options.retain(|option| !presets::is_indefinite(option.until));
        }
        options.into()
    });
    // A row that leaves while its menu is open, as after a live update moves
    // the item, must not leave the menu open for when the row comes back.
    let open_menu = menu_id.clone();
    use_drop(move || {
        if app.snooze_menu.peek().as_deref() == Some(open_menu.as_str()) {
            app.close_snooze_menu();
        }
    });
    let clear = (kind == MenuKind::Remind && clearable).then_some(shown.len());
    let custom_index = shown.len().saturating_add(usize::from(clear.is_some()));
    let rows = custom_index.saturating_add(1);
    let custom_id = id.clone();
    let custom_menu = menu_id.clone();
    let clear_id = id.clone();
    let clear_menu = menu_id.clone();
    rsx! {
        div {
            class: "snooze-backdrop",
            "aria-hidden": "true",
            onclick: move |_| app.close_snooze_menu(),
        }
        div {
            id: "{menu_id}",
            role: "menu",
            aria_labelledby: "{trigger}",
            class: "snooze-menu",
            for (index, option) in shown.iter().enumerate() {
                button {
                    key: "{option.id}",
                    r#type: "button",
                    role: "menuitem",
                    id: "{menu_id}-{index}",
                    class: "snooze-item",
                    tabindex: "-1",
                    onclick: {
                        let (id, shown, picked) = (id.clone(), Rc::clone(&shown), option.id.clone());
                        move |_| app.snooze_with(id.clone(), kind, &shown, &picked)
                    },
                    onkeydown: {
                        let (menu_id, trigger) = (menu_id.clone(), Rc::clone(&trigger));
                        move |event: KeyboardEvent| {
                            step_focus(&app, &event, index, rows, &menu_id, &trigger);
                        }
                    },
                    span { class: "truncate", "{option.label}" }
                    span { class: "snooze-when", "{option.when}" }
                }
            }
            div { role: "separator", class: "snooze-separator" }
            if let Some(clear_index) = clear {
                button {
                    r#type: "button",
                    role: "menuitem",
                    id: "{menu_id}-{clear_index}",
                    class: "snooze-item",
                    tabindex: "-1",
                    onclick: move |_| {
                        app.wait(clear_id.clone(), None);
                        app.close_snooze_menu();
                    },
                    onkeydown: {
                        let trigger = Rc::clone(&trigger);
                        move |event| step_focus(&app, &event, clear_index, rows, &clear_menu, &trigger)
                    },
                    "No reminder"
                }
            }
            button {
                r#type: "button",
                role: "menuitem",
                id: "{menu_id}-{custom_index}",
                class: "snooze-item",
                tabindex: "-1",
                onclick: move |_| app.open_custom_snooze(custom_id.clone(), kind),
                onkeydown: move |event| {
                    step_focus(&app, &event, custom_index, rows, &custom_menu, &trigger);
                },
                "Custom…"
            }
        }
    }
}

/// Moves focus between the `rows` of menu `menu_id` from row `index`.
/// Escape closes the menu and returns to `trigger`.
pub fn step_focus(
    app: &AppState,
    event: &KeyboardEvent,
    index: usize,
    rows: usize,
    menu_id: &str,
    trigger: &str,
) {
    let last = rows.saturating_sub(1);
    let target = match event.key() {
        Key::ArrowDown if index >= last => 0,
        Key::ArrowDown => index.saturating_add(1),
        Key::ArrowUp if index == 0 => last,
        Key::ArrowUp => index.saturating_sub(1),
        Key::Home => 0,
        Key::End => last,
        Key::Escape => {
            event.prevent_default();
            app.close_snooze_menu();
            send_eval(FOCUS_AFTER_RENDER_SCRIPT, trigger.to_owned());
            return;
        }
        Key::Tab => {
            app.close_snooze_menu();
            return;
        }
        _ => return,
    };
    event.prevent_default();
    send_eval(FOCUS_AFTER_RENDER_SCRIPT, format!("{menu_id}-{target}"));
}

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

/// The Snooze section of Settings: edits the snooze menu's presets, and
/// every change saves at once, apart from config.toml. Rows sort like the
/// menu when the section opens and then stay put, so a row never moves under
/// the pointer. Each row keeps a key, so its field state stays with it when
/// another row goes.
#[component]
pub fn SnoozeOptions() -> Element {
    let app = use_context::<AppState>();
    let mut rows = use_signal(|| {
        let mut rows = app
            .snooze_presets
            .peek()
            .iter()
            .copied()
            .enumerate()
            .collect::<Vec<_>>();
        presets::sort_rows(&mut rows, &local_now());
        rows
    });
    let mut next_key = use_signal(|| rows.peek().len());
    // The presets load from the webview after the app starts, perhaps after
    // this section first renders on first run, so the rows follow them.
    use_effect(move || {
        let stored = app.snooze_presets.read().clone();
        let shown = rows
            .peek()
            .iter()
            .map(|&(_, preset)| preset)
            .collect::<Vec<_>>();
        if presets::same_presets(&shown, &stored) {
            return;
        }
        let first = *next_key.peek();
        next_key.set(first.saturating_add(stored.len()));
        let mut fresh = stored
            .into_iter()
            .enumerate()
            .map(|(index, preset)| (first.saturating_add(index), preset))
            .collect::<Vec<_>>();
        presets::sort_rows(&mut fresh, &local_now());
        rows.set(fresh);
    });
    let mut fresh_key = move || {
        let key = next_key();
        next_key.set(key.saturating_add(1));
        key
    };
    let mut save = move |next: Vec<(usize, SnoozePreset)>| {
        app.set_snooze_presets(next.iter().map(|&(_, preset)| preset).collect());
        rows.set(next);
    };
    let now = local_now();
    let shown = rows();
    let list = shown.iter().map(|&(_, preset)| preset).collect::<Vec<_>>();
    let previews = presets::previews(&list, &now);
    let summary = presets::menu_summary(&list, &now);
    let full = list.len() >= MAX_PRESETS;
    let changed = !presets::same_presets(&list, &DEFAULT_PRESETS);
    rsx! {
        section { class: "pb-4", aria_label: "Snooze options",
            ul { class: "snooze-rows px-1",
                for (index, (key, preset)) in shown.iter().copied().enumerate() {
                    PresetRow {
                        key: "{key}",
                        number: index.saturating_add(1),
                        preset,
                        preview: previews.get(index).cloned().unwrap_or(RowPreview::Passed),
                        onchange: move |next: SnoozePreset| {
                            let mut edited = rows();
                            if let Some(row) = edited.get_mut(index) {
                                row.1 = next;
                            }
                            save(edited);
                        },
                        onremove: move |()| {
                            let mut edited = rows();
                            if index < edited.len() {
                                edited.remove(index);
                            }
                            save(edited);
                        },
                    }
                }
            }
            p { class: "px-1 pt-1 text-xs text-muted", "Menu now: {summary}" }
            div { class: "flex items-center gap-2 px-1 pt-1 text-xs text-muted",
                button {
                    r#type: "button",
                    class: "btn-text",
                    disabled: full,
                    onclick: move |_| {
                        let mut edited = rows();
                        let presets = edited
                            .iter()
                            .map(|&(_, preset)| preset)
                            .collect::<Vec<_>>();
                        edited.push((fresh_key(), presets::next_candidate(&presets)));
                        save(edited);
                    },
                    Icon { glyph: Glyph::Plus }
                    "Add option"
                }
                if full {
                    span { "Up to {MAX_PRESETS} options" }
                }
                if changed {
                    button {
                        r#type: "button",
                        class: "btn btn-small ml-auto",
                        onclick: move |_| {
                            let mut defaults = DEFAULT_PRESETS
                                .into_iter()
                                .map(|preset| (fresh_key(), preset))
                                .collect::<Vec<_>>();
                            presets::sort_rows(&mut defaults, &local_now());
                            save(defaults);
                        },
                        "Reset"
                    }
                }
            }
        }
    }
}

/// One preset's fields: when it wakes, then a duration or a time, its
/// preview as the menu lists it, and Remove.
#[component]
fn PresetRow(
    number: usize,
    preset: SnoozePreset,
    preview: RowPreview,
    onchange: EventHandler<SnoozePreset>,
    onremove: EventHandler<()>,
) -> Element {
    // Switching between a duration and a set time keeps the other kind's
    // last value, so a misclick on When can be undone without retyping it.
    let mut memory = use_signal(|| (60_u32, TimeOfDay::default()));
    let when = match preset {
        SnoozePreset::After { .. } => "after",
        SnoozePreset::At { day, .. } => day.key(),
    };
    rsx! {
        li {
            class: "snooze-row",
            role: "group",
            aria_label: "Snooze option {number}",
            select {
                class: "link-select",
                aria_label: "When",
                onchange: move |event| {
                    let (minutes, time) = memory();
                    let value = event.value();
                    let next = match (preset, PresetDay::from_key(&value)) {
                        (SnoozePreset::After { .. }, None) => return,
                        (SnoozePreset::At { time, .. }, None) => {
                            memory.set((minutes, time));
                            SnoozePreset::After { minutes }
                        }
                        (SnoozePreset::After { minutes }, Some(day)) => {
                            memory.set((minutes, time));
                            SnoozePreset::At { day, time }
                        }
                        (SnoozePreset::At { time, .. }, Some(day)) => SnoozePreset::At { day, time },
                    };
                    onchange.call(next);
                },
                option { value: "after", selected: when == "after", "In" }
                for day in PresetDay::ALL {
                    option { value: day.key(), selected: when == day.key(), {day.label()} }
                }
            }
            match preset {
                SnoozePreset::After { minutes } => rsx! {
                    DurationFields {
                        minutes,
                        onchange: move |minutes| onchange.call(SnoozePreset::After { minutes }),
                    }
                },
                SnoozePreset::At { day, time } => rsx! {
                    span { class: "text-xs text-muted", "at" }
                    input {
                        class: "link-select",
                        r#type: "time",
                        aria_label: "Time",
                        value: "{time}",
                        onchange: move |event| {
                            if let Some(time) = TimeOfDay::parse(&event.value()) {
                                onchange.call(SnoozePreset::At { day, time });
                            }
                        },
                    }
                },
            }
            span { class: "snooze-preview",
                match &preview {
                    RowPreview::Menu { label, when } => rsx! {
                        span { class: "text-text", "{label}" }
                        span { class: "ps-2 tabular-nums", "{when}" }
                    },
                    other => rsx! {
                        {other.note().unwrap_or_default()}
                    },
                }
            }
            button {
                r#type: "button",
                class: "btn-icon",
                aria_label: "Remove snooze option {number}",
                onclick: move |_| onremove.call(()),
                Icon { glyph: Glyph::X }
            }
        }
    }
}

/// A duration's amount and unit. The amount saves when the field commits
/// (blur, Enter, or a step), so half-typed values never save, and an
/// unreadable one puts the saved amount back.
#[component]
fn DurationFields(minutes: u32, onchange: EventHandler<u32>) -> Element {
    // The chosen unit stays while stepping, so 59 → 60 minutes does not jump to hours.
    let mut chosen = use_signal(|| presets::split_minutes(minutes).1);
    let mut resets = use_signal(|| 0_u32);
    let unit = if minutes.is_multiple_of(chosen().minutes()) {
        chosen()
    } else {
        presets::split_minutes(minutes).1
    };
    let amount = minutes.checked_div(unit.minutes()).unwrap_or_default();
    let max_amount = MAX_PRESET_MINUTES
        .checked_div(unit.minutes())
        .unwrap_or_default();
    // Keyed by unit and resets only: a commit leaves the typed amount in
    // place, so the field keeps focus while stepping.
    let field = format!("{}-{}", unit.key(), resets());
    rsx! {
        for key in iter::once(field) {
            input {
                key: "{key}",
                class: "link-select w-16",
                r#type: "number",
                aria_label: "Amount",
                min: "1",
                max: "{max_amount}",
                step: "1",
                initial_value: "{amount}",
                onchange: move |event| {
                    let typed = event.value().trim().parse::<u32>().ok();
                    let next = typed.map(|typed| typed.clamp(1, max_amount));
                    if let Some(next) = next
                        && next != amount
                    {
                        onchange.call(next.saturating_mul(unit.minutes()));
                    }
                    // An unreadable or out-of-range entry shows what was saved.
                    if next.is_none() || next != typed {
                        resets.set(resets().wrapping_add(1));
                    }
                },
            }
        }
        select {
            class: "link-select",
            aria_label: "Unit",
            onchange: move |event| {
                if let Some(next) = DurationUnit::from_key(&event.value()) {
                    chosen.set(next);
                    onchange.call(amount.saturating_mul(next.minutes()).min(MAX_PRESET_MINUTES));
                }
            },
            for choice in DurationUnit::ALL {
                option { value: choice.key(), selected: unit == choice, {choice.name(amount)} }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{api::Inbox, ui::use_app_state};
    use dioxus::core::NoOpMutations;
    use std::{cell::RefCell, sync::Arc};

    /// Renders `view` with app state that the test can change between renders
    #[derive(Clone)]
    struct HarnessProps {
        view: fn() -> Element,
        handle: Rc<RefCell<Option<AppState>>>,
    }

    impl PartialEq for HarnessProps {
        fn eq(&self, other: &Self) -> bool {
            Rc::ptr_eq(&self.handle, &other.handle)
        }
    }

    #[allow(non_snake_case)]
    fn Harness(props: HarnessProps) -> Element {
        let HarnessProps { view, handle } = props;
        let state = use_app_state(Inbox {
            revision: 1,
            threads: Arc::from(Vec::new()),
            sources: Vec::new(),
            setup: Vec::new(),
            needs_config: false,
            fixtures: false,
            mention_names: Vec::new(),
            generation: 0,
        });
        *handle.borrow_mut() = Some(state);
        view()
    }

    struct Screen {
        vdom: VirtualDom,
        state: AppState,
    }

    impl Screen {
        fn new(view: fn() -> Element) -> Self {
            let handle = Rc::new(RefCell::new(None));
            let mut vdom = VirtualDom::new_with_props(
                Harness,
                HarnessProps {
                    view,
                    handle: Rc::clone(&handle),
                },
            );
            vdom.rebuild_in_place();
            let state = handle.borrow().expect("state initialized");
            Self { vdom, state }
        }

        /// Changes the state, then renders as the webview would show it
        fn after(&mut self, change: impl FnOnce(AppState)) -> String {
            let state = self.state;
            self.vdom.in_runtime(|| change(state));
            self.vdom.render_immediate(&mut NoOpMutations);
            dioxus::ssr::render(&self.vdom)
        }
    }

    fn row_menu() -> Element {
        rsx! {
            SnoozeMenu {
                id: ThreadId::from_stored("ticket:OPS-1".to_owned()),
                menu_id: "menu".to_owned(),
                labelled: false,
            }
        }
    }

    fn remind_menu() -> Element {
        rsx! {
            SnoozeMenu {
                id: ThreadId::from_stored("ticket:OPS-1".to_owned()),
                menu_id: "menu".to_owned(),
                labelled: true,
                kind: MenuKind::Remind,
            }
        }
    }

    fn remind_menu_with_reminder() -> Element {
        rsx! {
            SnoozeMenu {
                id: ThreadId::from_stored("ticket:OPS-1".to_owned()),
                menu_id: "menu".to_owned(),
                labelled: true,
                kind: MenuKind::Remind,
                reminder: Timestamp::now(),
            }
        }
    }

    #[rstest::rstest]
    #[case::without_a_reminder(remind_menu, &["In 1 hour", "In 3 hours", "Custom…"])]
    #[case::with_a_reminder(remind_menu_with_reminder, &["In 1 hour", "In 3 hours", "No reminder", "Custom…"])]
    fn the_remind_menu_offers_presets_and_clears_only_a_set_reminder(
        #[case] view: fn() -> Element,
        #[case] rows: &[&str],
    ) {
        let mut screen = Screen::new(view);
        let closed = screen.after(durations);
        assert!(closed.contains(">Remind<"), "{closed}");
        let open = screen.after(|mut state| state.snooze_menu.set(Some("menu".to_owned())));
        assert!(!open.contains("Indefinitely"), "{open}");
        assert_eq!(
            open.contains("No reminder"),
            rows.contains(&"No reminder"),
            "{open}"
        );
        let positions = rows
            .iter()
            .map(|row| open.find(row).unwrap_or_else(|| panic!("{row} in {open}")))
            .collect::<Vec<_>>();
        assert!(positions.is_sorted(), "{open}");
        let last = rows.len().saturating_sub(1);
        assert!(open.contains(&format!(r#"id="menu-{last}""#)), "{open}");
    }

    fn durations(mut state: AppState) {
        state.snooze_presets.set(vec![
            SnoozePreset::After { minutes: 180 },
            SnoozePreset::After { minutes: 60 },
        ]);
    }

    #[test]
    fn the_menu_opens_with_presets_soonest_first_then_custom() {
        let mut screen = Screen::new(row_menu);
        let closed = screen.after(durations);
        assert!(closed.contains("aria-expanded=false"), "{closed}");
        assert!(!closed.contains(r#"role="menu""#), "{closed}");

        let open = screen.after(|mut state| state.snooze_menu.set(Some("menu".to_owned())));
        assert!(open.contains("aria-expanded=true"), "{open}");
        let rows = ["In 1 hour", "In 3 hours", "Indefinitely", "Custom…"];
        let positions = rows
            .iter()
            .map(|row| open.find(row).unwrap_or_else(|| panic!("{row} in {open}")))
            .collect::<Vec<_>>();
        assert!(positions.is_sorted(), "{open}");
        // The first preset carries the id the button focuses on opening.
        let first = open.find(r#"id="menu-0""#).expect("first row");
        assert!(first < positions[0], "{open}");

        let other = screen.after(|mut state| state.snooze_menu.set(Some("other".to_owned())));
        assert!(!other.contains(r#"role="menu""#), "{other}");

        screen.after(|mut state| state.snooze_menu.set(Some("menu".to_owned())));
        let closed = screen.after(AppState::close_snooze_menu);
        assert!(!closed.contains(r#"role="menu""#), "{closed}");
    }

    /// The row menu, shown while Settings is closed, to stand in for a row
    /// that leaves and comes back
    fn leaving_row() -> Element {
        let state = use_context::<AppState>();
        if (state.settings.open)() {
            return rsx! {};
        }
        row_menu()
    }

    #[test]
    fn a_menu_whose_row_leaves_stays_closed_when_the_row_returns() {
        let mut screen = Screen::new(leaving_row);
        let open = screen.after(|mut state| state.snooze_menu.set(Some("menu".to_owned())));
        assert!(open.contains(r#"role="menu""#), "{open}");
        screen.after(|mut state| state.settings.open.set(true));
        let back = screen.after(|mut state| state.settings.open.set(false));
        assert!(back.contains("aria-expanded=false"), "{back}");
        assert!(!back.contains(r#"role="menu""#), "{back}");
    }

    /// The editor, mounted while Settings is open, as the screen mounts it
    fn editor() -> Element {
        let state = use_context::<AppState>();
        if !(state.settings.open)() {
            return rsx! {};
        }
        rsx! {
            SnoozeOptions {}
        }
    }

    #[test]
    fn the_editor_offers_reset_only_for_changed_presets_and_stops_at_the_limit() {
        let mut screen = Screen::new(editor);
        let defaults = screen.after(|mut state| state.settings.open.set(true));
        assert!(defaults.contains("Snooze options"), "{defaults}");
        assert!(!defaults.contains(">Reset<"), "{defaults}");
        assert!(defaults.contains("Menu now: "), "{defaults}");
        assert!(!defaults.contains("Up to 8 options"), "{defaults}");

        let full = screen.after(|mut state| {
            state.settings.open.set(false);
            state.snooze_presets.set(
                (1..=8)
                    .map(|hours| SnoozePreset::After {
                        minutes: hours * 60,
                    })
                    .collect(),
            );
        });
        assert!(!full.contains("Snooze options"), "{full}");
        let full = screen.after(|mut state| state.settings.open.set(true));
        assert!(full.contains(">Reset<"), "{full}");
        assert!(full.contains("Up to 8 options"), "{full}");
        assert!(full.contains("disabled"), "{full}");
        assert_eq!(full.matches(r#"role="group""#).count(), 8, "{full}");
    }

    #[test]
    fn the_editor_follows_presets_that_load_after_it_opens() {
        let mut screen = Screen::new(editor);
        let defaults = screen.after(|mut state| state.settings.open.set(true));
        assert!(!defaults.contains(">Reset<"), "{defaults}");

        screen.after(durations);
        let loaded = screen.after(|_| {});

        assert_eq!(loaded.matches(r#"role="group""#).count(), 2, "{loaded}");
        assert!(loaded.contains(">Reset<"), "{loaded}");
    }

    #[test]
    fn the_editor_says_why_the_menu_leaves_a_row_out() {
        let mut screen = Screen::new(editor);
        let html = screen.after(|mut state| {
            state.snooze_presets.set(vec![
                SnoozePreset::After { minutes: 60 },
                SnoozePreset::After { minutes: 60 },
            ]);
            state.settings.open.set(true);
        });
        assert!(html.contains("Duplicate of an option above"), "{html}");
        assert!(
            html.contains("Menu now: In 1 hour · Indefinitely"),
            "{html}"
        );
    }

    fn dialog() -> Element {
        rsx! {
            CustomSnoozeSlot {}
        }
    }

    #[test]
    fn the_custom_dialog_opens_on_a_date_an_hour_ahead_and_closes() {
        let mut screen = Screen::new(dialog);
        let html = screen.after(|mut state| {
            state.custom_snooze.set(Some((
                ThreadId::from_stored("ticket:OPS-1".to_owned()),
                MenuKind::Snooze,
            )));
        });
        assert!(html.contains(r#"role="dialog""#), "{html}");
        assert!(html.contains("aria-pressed=true>Date and time"), "{html}");
        assert!(
            html.contains(&format!(r#"id="{CUSTOM_FIRST_FIELD}""#)),
            "{html}"
        );
        let hour_ahead = local_now()
            .checked_add(SignedDuration::from_hours(1))
            .expect("in range");
        let today = local_now().date().to_string();
        assert!(html.contains(&format!(r#"min="{today}""#)), "{html}");
        assert!(html.contains(&hour_ahead.date().to_string()), "{html}");

        let closed = screen.after(|mut state| state.custom_snooze.set(None));
        assert!(!closed.contains(r#"role="dialog""#), "{closed}");
    }

    #[test]
    fn the_custom_dialog_sets_a_reminder_for_a_waiting_item() {
        let mut screen = Screen::new(dialog);
        let html = screen.after(|mut state| {
            state.custom_snooze.set(Some((
                ThreadId::from_stored("ticket:OPS-1".to_owned()),
                MenuKind::Remind,
            )));
        });
        assert!(html.contains("Custom reminder"), "{html}");
        assert!(html.contains(">Remind</button>"), "{html}");
        assert!(!html.contains("Snooze for"), "{html}");
    }
}
