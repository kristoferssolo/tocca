//! The snooze and wait-reminder button, popup menu of presets, and keyboard
//! focus navigation between menu rows.

use crate::{
    domain::ThreadId,
    ui::{
        AppState, FOCUS_AFTER_RENDER_SCRIPT,
        icons::Icon,
        send_eval,
        shortcuts::keymap::Command,
        snooze::{
            MenuKind, local_now,
            presets::{self, SnoozeOption},
        },
    },
};
use dioxus::prelude::*;
use jiff::Timestamp;
use std::rc::Rc;

/// A snooze button that opens the menu of presets, soonest first, then
/// Custom…. Opening it focuses the first preset, so Enter or one more click
/// snoozes with it. `labelled` shows `Snooze` beside the icon. A list passes
/// the item's `title`, so a screen reader can tell its buttons apart.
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
    #[props(default)] title: Option<String>,
) -> Element {
    let app = use_context::<AppState>();
    let open_for = menu_id.clone();
    let open = use_memo(move || app.snooze_menu.read().as_deref() == Some(open_for.as_str()))();
    let toggle_for = menu_id.clone();
    let label = kind.label();
    let tip = (!labelled).then(|| app.shortcuts.tip(label, Command::Snooze));
    let name = (!labelled)
        .then(|| title.map_or_else(|| label.to_owned(), |title| format!("{label} {title}")));
    rsx! {
        span { class: "snooze-anchor",
            button {
                r#type: "button",
                id: "{menu_id}-trigger",
                class: if labelled { "btn-icon btn-label" } else { "btn-icon" },
                "data-tip": tip,
                "data-open": if open { "" },
                aria_label: name,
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
    let clear = (kind == MenuKind::Remind && clearable).then_some(shown.len());
    let custom_index = shown.len().saturating_add(usize::from(clear.is_some()));
    let rows = custom_index.saturating_add(1);
    let custom_id = id.clone();
    let custom_menu = menu_id.clone();
    let clear_id = id.clone();
    let clear_menu = menu_id.clone();
    rsx! {
        MenuPopup { id: menu_id.clone(), labelled_by: trigger.to_string(),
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

/// The frame of an open menu, over a backdrop that closes it.
#[component]
pub fn MenuPopup(
    id: String,
    #[props(default = "menu")] role: &'static str,
    labelled_by: Option<String>,
    label: Option<String>,
    children: Element,
) -> Element {
    let app = use_context::<AppState>();
    // What the menu belongs to can leave while it is open, as after a live
    // update, and must not come back with the menu open.
    let open = id.clone();
    use_drop(move || {
        if app.snooze_menu.peek().as_deref() == Some(open.as_str()) {
            app.close_snooze_menu();
        }
    });
    rsx! {
        div {
            class: "snooze-backdrop",
            "aria-hidden": "true",
            onclick: move |_| app.close_snooze_menu(),
        }
        div {
            id: "{id}",
            role,
            aria_labelledby: labelled_by,
            aria_label: label,
            class: "snooze-menu",
            {children}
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
            // A drawer around the menu stays open until a second Escape
            event.stop_propagation();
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
