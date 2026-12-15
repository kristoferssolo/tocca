//! The keybindings section of Settings. A click on a key records a new one,
//! which saves at once, apart from config.toml.

use super::{Command, Editing, Keymap, keymap::Group};
use crate::ui::{
    AppState,
    icons::{Glyph, Icon},
};
use dioxus::prelude::*;

pub const SECTION_ID: &str = "settings-keybindings";

pub(super) fn key_id(command: Command) -> String {
    format!("keybinding-{command:?}")
}

pub(super) fn recorder_id(command: Command) -> String {
    format!("keybinding-{command:?}-recorder")
}

pub(super) fn replace_id(command: Command) -> String {
    format!("keybinding-{command:?}-replace")
}

#[component]
pub fn Keybindings() -> Element {
    let shortcuts = use_context::<AppState>().shortcuts;
    let mut query = use_signal(String::new);
    // A key left recording would swallow every key press after this.
    use_drop(move || {
        let mut editing = shortcuts.editing;
        editing.set(Editing::Idle);
    });
    let keymap = shortcuts.keymap.read();
    let mac = (shortcuts.mac)();
    let groups = Group::ALL
        .into_iter()
        .map(|group| {
            let commands = group
                .commands()
                .filter(|command| keymap.matches(*command, &query.read(), mac))
                .collect::<Vec<_>>();
            (group, commands)
        })
        .filter(|(_, commands)| !commands.is_empty())
        .collect::<Vec<_>>();
    rsx! {
        section {
            id: SECTION_ID,
            class: "pb-6 outline-none",
            tabindex: "-1",
            aria_label: "Keybindings",
            div { class: "flex items-end gap-2.5",
                h2 { class: "settings-heading", "Keybindings" }
                if keymap.is_changed() {
                    button {
                        r#type: "button",
                        class: "btn btn-small mr-1 ml-auto",
                        onclick: move |_| shortcuts.change(|keymap| *keymap = Keymap::default()),
                        "Reset all"
                    }
                }
            }
            div { class: "relative px-1 pt-1 text-muted",
                span { class: "keybinding-search-icon",
                    Icon { glyph: Glyph::Search }
                }
                input {
                    class: "settings-input keybinding-search",
                    r#type: "text",
                    aria_label: "Search keybindings",
                    placeholder: "Search keybindings",
                    spellcheck: "false",
                    autocomplete: "off",
                    value: "{query}",
                    oninput: move |event| query.set(event.value()),
                    onkeydown: move |event| {
                        if event.key() == Key::Escape && !query.peek().is_empty() {
                            event.stop_propagation();
                            query.set(String::new());
                        }
                    },
                }
            }
            if groups.is_empty() {
                p { class: "px-1 py-6 text-muted", "No keybindings match your search." }
            }
            for (group, commands) in groups {
                h3 { class: "settings-heading", "{group.title()}" }
                ul {
                    for command in commands {
                        KeybindingRow { key: "{command:?}", command }
                    }
                }
            }
        }
    }
}

/// An action and its key. Reset and Unassign show on hover or focus.
#[component]
fn KeybindingRow(command: Command) -> Element {
    let shortcuts = use_context::<AppState>().shortcuts;
    let editing = use_memo(move || {
        let editing = shortcuts.editing.read();
        match &*editing {
            Editing::Recording { command: at, .. } | Editing::Clash { command: at, .. }
                if *at == command =>
            {
                editing.clone()
            }
            _ => Editing::Idle,
        }
    })();
    let state = use_memo(move || {
        let keymap = shortcuts.keymap.read();
        (keymap.chord(command), keymap.is_custom(command))
    })();
    let (chord, custom) = state;
    let mac = (shortcuts.mac)();
    let label = command.label();
    let change_label = chord.as_ref().map_or_else(
        || format!("Set key for {label}"),
        |chord| format!("Change key for {label}: {}", chord.label(mac)),
    );
    let escape = move |event: KeyboardEvent| {
        if event.key() == Key::Escape {
            event.stop_propagation();
            shortcuts.finish(command);
        }
    };
    rsx! {
        li { class: "keybinding-row",
            span { class: "mr-auto flex min-w-0 items-baseline gap-2",
                span { class: "truncate", "{label}" }
                if custom {
                    span { class: "text-xs text-muted", "Custom" }
                }
            }
            match editing {
                Editing::Recording { reserved, .. } => rsx! {
                    if let Some(reserved) = reserved {
                        span { class: "settings-error", role: "alert", "{reserved.label(mac)} is reserved" }
                    } else {
                        span { class: "settings-hint max-[560px]:hidden", "Esc cancels, Backspace clears" }
                    }
                    input {
                        id: recorder_id(command),
                        class: "settings-input keybinding-recorder",
                        r#type: "text",
                        readonly: true,
                        aria_label: "New key for {label}",
                        placeholder: "Press shortcut",
                        onblur: move |_| shortcuts.stop_recording(command),
                    }
                },
                Editing::Clash { chord, owner, .. } => rsx! {
                    span { class: "settings-error", role: "alert", "Used by {owner.label()}" }
                    button {
                        r#type: "button",
                        class: "btn btn-small",
                        onkeydown: escape,
                        onclick: move |_| shortcuts.finish(command),
                        "Cancel"
                    }
                    button {
                        id: replace_id(command),
                        r#type: "button",
                        class: "btn btn-small btn-primary",
                        onkeydown: escape,
                        onclick: move |_| shortcuts.replace(),
                        "Replace"
                    }
                    span { class: "keybinding-key",
                        Keycaps { keys: chord.keys(mac) }
                    }
                },
                Editing::Idle => rsx! {
                    span { class: "keybinding-actions",
                        if custom {
                            button {
                                r#type: "button",
                                class: "btn-text text-xs",
                                aria_label: "Reset {label}",
                                onclick: move |_| shortcuts.reset(command),
                                "Reset"
                            }
                        }
                        if chord.is_some() {
                            button {
                                r#type: "button",
                                class: "btn-text text-xs",
                                aria_label: "Unassign {label}",
                                onclick: move |_| {
                                    shortcuts.change(|keymap| keymap.unassign(command));
                                    shortcuts.finish(command);
                                },
                                "Unassign"
                            }
                        }
                    }
                    button {
                        id: key_id(command),
                        r#type: "button",
                        class: "keybinding-key",
                        aria_label: change_label,
                        onclick: move |_| shortcuts.record(command),
                        if let Some(chord) = chord {
                            Keycaps { keys: chord.keys(mac) }
                        } else {
                            span { class: "text-muted", "Unassigned" }
                        }
                    }
                },
            }
        }
    }
}

/// One keycap per key
#[component]
fn Keycaps(keys: Vec<String>) -> Element {
    rsx! {
        for key in keys {
            kbd { key: "{key}", class: "keycap", "{key}" }
        }
    }
}
