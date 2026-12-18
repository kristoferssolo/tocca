//! Per-service token management row in Settings: status, replace form, and
//! connection test trigger.

use crate::{
    settings::{Service, TokenState},
    ui::{
        AppState,
        settings::{Row, state::TokenNote},
    },
};
use dioxus::prelude::*;

/// Whether `service`'s token is set, Replace, and Test connection. The
/// token is never shown; Replace takes a new one.
#[component]
pub(super) fn TokenRow(service: Service, state: TokenState) -> Element {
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
