//! Section and field controls for config.toml settings: text inputs, toggles,
//! weekday pickers, provider selects, and the standup prompt editor.

use crate::{
    settings::{Field, Kind, Provider, Section, TokenState},
    ui::{
        AppState,
        settings::{Row, TIME_ZONES_ID, TITLE_ID, tokens::TokenRow},
    },
};
use dioxus::prelude::*;
use std::collections::HashSet;

const WEEKDAYS: [(&str, &str); 7] = [
    ("monday", "Mon"),
    ("tuesday", "Tue"),
    ("wednesday", "Wed"),
    ("thursday", "Thu"),
    ("friday", "Fri"),
    ("saturday", "Sat"),
    ("sunday", "Sun"),
];

#[component]
pub(super) fn SettingsSection(
    section: Section,
    database_path: String,
    token: Option<TokenState>,
) -> Element {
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
pub(super) fn customized(field: Field, text: String) -> String {
    if text.trim() == field.placeholder() {
        String::new()
    } else {
        text
    }
}
