//! Token management row in Settings: status, replace form, and
//! connection test trigger.

use crate::{
    domain::Source,
    settings::TokenState,
    ui::{
        AppState,
        settings::{Row, state::TokenNote},
    },
};
use dioxus::prelude::*;

/// Whether `source`'s token is set, Replace, and Test connection. The
/// token is never shown; Replace takes a new one.
#[component]
pub(super) fn TokenRow(source: Source, state: TokenState) -> Element {
    let app = use_context::<AppState>();
    let settings = app.settings;
    let mut drafts = settings.token_drafts;
    // Let the webview own the password field. Writing each keystroke back
    // across the desktop bridge can overwrite the next one.
    let can_save = use_memo(move || {
        drafts
            .read()
            .get(&source)
            .map(|value| !value.trim().is_empty())
    })();
    let note = use_memo(move || settings.tokens.read().get(&source).cloned())();
    let busy = matches!(note, Some(TokenNote::Saving | TokenNote::Testing));
    let id = format!("token-{source}");
    let (status, replace) = match &state {
        TokenState::Set => ("Set", "Replace"),
        TokenState::Missing => ("Not set", "Add"),
        TokenState::Unreadable(_) => ("Unreadable", "Replace"),
    };
    rsx! {
        Row {
            label: token_label(source).to_owned(),
            hint: None,
            control_id: can_save.map(|_| id.clone()),
            if let Some(valid) = can_save {
                form {
                    class: "flex items-center gap-1.5",
                    onsubmit: move |event| {
                        event.prevent_default();
                        settings.store_token(&app, source);
                    },
                    input {
                        id: "{id}",
                        class: "settings-input",
                        r#type: "password",
                        autocomplete: "off",
                        spellcheck: "false",
                        autofocus: true,
                        placeholder: "Paste the {source.name()} token",
                        oninput: move |event| {
                            drafts.write().insert(source, event.value());
                        },
                        onkeydown: move |event| {
                            if event.key() == Key::Escape {
                                event.stop_propagation();
                                settings.replacing(source, false);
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
                        onclick: move |_| settings.replacing(source, false),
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
                        onclick: move |_| settings.replacing(source, true),
                        "{replace}"
                    }
                    button {
                        r#type: "button",
                        class: "btn btn-small",
                        disabled: busy || state != TokenState::Set,
                        onclick: move |_| settings.test(source),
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

/// What the source calls its token
const fn token_label(source: Source) -> &'static str {
    match source {
        Source::Jira => "API token",
        Source::GitHub => "Personal access token",
        Source::Slack => "User token",
    }
}
