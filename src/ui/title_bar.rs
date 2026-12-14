//! The bar across the top of the window. The window draws no title bar of its
//! own, so this one leaves room for the traffic lights, moves the window when
//! dragged, and zooms it on a double click.

#[cfg(feature = "desktop")]
use dioxus::desktop;
use dioxus::{html::input_data::MouseButton, prelude::*};
#[cfg(feature = "desktop")]
use std::time::Duration;
use std::{cell::Cell, rc::Rc, time::Instant};

/// Room the macOS traffic lights take at the left of the bar.
const TRAFFIC_LIGHTS: &str = "pl-[84px]";

/// Two presses this close together zoom the window.
#[cfg(feature = "desktop")]
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

#[component]
pub fn TitleBar() -> Element {
    let last_press = use_hook(|| Rc::new(Cell::new(None)));
    rsx! {
        header {
            class: "flex h-9 shrink-0 items-center bg-canvas select-none {TRAFFIC_LIGHTS}",
            onmousedown: move |event| {
                if event.trigger_button() == Some(MouseButton::Primary) {
                    press(&last_press);
                }
            },
            span { class: "ml-1 text-xs font-semibold tracking-[-0.01em] text-muted",
                "tocca"
            }
        }
    }
}

/// Drags the window, or zooms it on a second press soon after the first.
/// The drag holds the mouse until release, so the webview may never see the
/// second press as a double click.
#[cfg(feature = "desktop")]
fn press(last: &Cell<Option<Instant>>) {
    let now = Instant::now();
    let double = last
        .replace(Some(now))
        .is_some_and(|before| now.duration_since(before) < DOUBLE_CLICK);
    let window = desktop::window();
    if double {
        last.set(None);
        window.toggle_maximized();
    } else {
        window.drag();
    }
}

/// Only the desktop app owns its window.
#[cfg(not(feature = "desktop"))]
const fn press(_last: &Cell<Option<Instant>>) {}
