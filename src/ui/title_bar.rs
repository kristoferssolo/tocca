//! The bar across the top of the window. The window draws no title bar of its
//! own, so this one leaves room for the traffic lights, moves the window when
//! dragged, and zooms it on a double click.

use crate::{
    domain::{ThreadId, ThreadState},
    ui::{
        AppState, Standup,
        badge::{Badge, BadgeMark},
        icons::{Glyph, Icon},
        view,
    },
};
use dioxus::prelude::*;
use std::{cell::Cell, rc::Rc};

/// Room the macOS traffic lights take at the left of the bar.
const TRAFFIC_LIGHTS: &str = "pl-[84px]";

/// Two presses this close together zoom the window.
#[cfg(feature = "desktop")]
const DOUBLE_CLICK: std::time::Duration = std::time::Duration::from_millis(400);

#[component]
pub fn TitleBar() -> Element {
    let mut state = use_context::<AppState>();
    let thread = use_memo(move || state.selected_thread())();
    let sidebar_open = (state.sidebar_open)();
    let history = state.history.read();
    let (can_go_back, can_go_forward) = (history.can_go_back(), history.can_go_forward());
    drop(history);
    let standup = *state.standup.read() != Standup::Closed;
    let last_press = use_hook(|| Rc::new(Cell::new(None)));
    rsx! {
        header {
            class: "flex h-10 shrink-0 items-center border-b border-border bg-canvas select-none",
            onmousedown: move |event| {
                if event.trigger_button() == Some(dioxus::html::input_data::MouseButton::Primary)
                {
                    press(&last_press);
                }
            },
            div {
                class: "flex h-full shrink-0 items-center gap-1 pr-2 {TRAFFIC_LIGHTS}",
                class: if sidebar_open { "w-[280px] border-r border-border bg-sidebar" },
                Controls {
                    button {
                        r#type: "button",
                        class: "btn-icon",
                        "aria-label": if sidebar_open { "Hide sidebar" } else { "Show sidebar" },
                        "data-tip": if sidebar_open { "Hide sidebar" } else { "Show sidebar" },
                        onclick: move |_| state.sidebar_open.toggle(),
                        Icon { glyph: Glyph::PanelLeft }
                    }
                }
                span { class: "ml-1 font-semibold tracking-[-0.01em] text-text", "tocca" }
                if sidebar_open {
                    span { class: "flex-1" }
                }
                Controls {
                    button {
                        r#type: "button",
                        class: "btn-icon",
                        "aria-label": "Back",
                        "data-tip": "Back",
                        disabled: !can_go_back,
                        onclick: move |_| state.go_back(),
                        Icon { glyph: Glyph::ChevronLeft }
                    }
                    button {
                        r#type: "button",
                        class: "btn-icon",
                        "aria-label": "Forward",
                        "data-tip": "Forward",
                        disabled: !can_go_forward,
                        onclick: move |_| state.go_forward(),
                        Icon { glyph: Glyph::ChevronRight }
                    }
                }
            }
            div { class: "flex h-full min-w-0 flex-1 items-center gap-2 pr-2 pl-4",
                if standup {
                    span { class: "truncate font-medium text-text", "Standup" }
                } else if let Some(thread) = thread {
                    BadgeMark { badge: Badge::for_thread(&thread) }
                    if let Some(project) = &thread.project {
                        span { class: "shrink-0 text-muted", "{project}" }
                        span { class: "shrink-0 text-faint", "/" }
                    }
                    span { class: "min-w-0 truncate font-medium text-text", "{thread.title}" }
                    span { class: "flex-1" }
                    Controls {
                        MarkButtons { id: thread.id.clone(), state: thread.state }
                        if let Some((app, url)) = view::open_link(&thread) {
                            a {
                                class: "btn-icon",
                                href: "{url}",
                                "aria-label": "Open in {app}",
                                "data-tip": "Open in {app}",
                                "data-tip-side": "bottom",
                                Icon { glyph: Glyph::ExternalLink }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Buttons in the bar. A press on them must not start a window drag.
#[component]
fn Controls(children: Element) -> Element {
    rsx! {
        span {
            class: "flex shrink-0 items-center gap-0.5",
            onmousedown: move |event| event.stop_propagation(),
            {children}
        }
    }
}

/// Snooze and Settle for an unmarked thread; Reopen for a snoozed or settled
/// one.
#[component]
fn MarkButtons(id: ThreadId, state: ThreadState) -> Element {
    let app = use_context::<AppState>();
    if matches!(
        state,
        ThreadState::Snoozed { .. } | ThreadState::Settled { .. }
    ) {
        return rsx! {
            button {
                r#type: "button",
                class: "btn-icon btn-label",
                onclick: move |_| app.reopen(id.clone()),
                Icon { glyph: Glyph::Undo }
                "Reopen"
            }
        };
    }
    let snooze_id = id.clone();
    rsx! {
        button {
            r#type: "button",
            class: "btn-icon btn-label",
            onclick: move |_| app.snooze(snooze_id.clone()),
            Icon { glyph: Glyph::Clock }
            "Snooze"
        }
        button {
            r#type: "button",
            class: "btn-icon btn-label",
            onclick: move |_| app.settle(id.clone()),
            Icon { glyph: Glyph::Check }
            "Settle"
        }
    }
}

/// Drags the window, or zooms it on a second press soon after the first.
/// The drag holds the mouse until release, so the webview may never see the
/// second press as a double click.
#[cfg(feature = "desktop")]
fn press(last: &Cell<Option<std::time::Instant>>) {
    let now = std::time::Instant::now();
    let double = last
        .replace(Some(now))
        .is_some_and(|before| now.duration_since(before) < DOUBLE_CLICK);
    let window = dioxus::desktop::window();
    if double {
        last.set(None);
        window.toggle_maximized();
    } else {
        window.drag();
    }
}

/// Only the desktop app owns its window.
#[cfg(not(feature = "desktop"))]
const fn press(_last: &Cell<Option<std::time::Instant>>) {}
