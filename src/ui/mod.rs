//! The main screen: the user's work as an outline whose items expand in place.

// `#[component]` derives `Props`, which emits an empty enum for every
// component and trips this lint.
#![allow(clippy::empty_enums)]

mod attention;
mod detail;
mod icons;
mod navigator;
mod outline;
mod settings;
mod shortcuts;
mod sidebars;
mod snooze;
mod standup;
mod state;
mod time;
mod title_bar;
mod view;

#[cfg(feature = "server")]
use crate::backend;
use crate::{
    api::{self, Inbox},
    ui::{
        outline::{Outline, Shelves},
        settings::SettingsSlot,
        shortcuts::{keymap::Keymap, use_shortcuts},
        sidebars::{DrawerBackdrop, Navigator, Rail},
        snooze::presets,
        standup::Standup,
        state::{AppState, Starting, use_app_state},
        title_bar::TitleBar,
        view::{Phase, Replay},
    },
};
use dioxus::{core::spawn_forever, prelude::*};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

const FAVICON: Asset = asset!("/assets/favicon.ico");
const TAILWIND_CSS: Asset = asset!("/assets/tailwind.css");
const SIDEBAR_MOTION_JS: Asset = asset!("/assets/sidebar-motion.js");
const TOOLTIP_JS: Asset = asset!("/assets/tooltip.js");
const SPLIT_JS: Asset = asset!("/assets/split.js");

/// Webview `localStorage` keys for UI preferences that last across restarts.
const TAB_ORDER_KEY: &str = "tocca.tab-order";
const SHELVES_KEY: &str = "tocca.open-shelves";
const PINS_KEY: &str = "tocca.pins";
const PANELS_KEY: &str = "tocca.panels";
const PRESETS_KEY: &str = "tocca.snooze-presets";
const KEYMAP_KEY: &str = "tocca.keybindings";

/// Read preferences together but decode each separately so a malformed
/// entry cannot reset the others.
const LOAD_PREFS_SCRIPT: &str = "const prefs = {}; \
    for (const key of await dioxus.recv()) { \
        const value = localStorage.getItem(key); \
        if (value !== null) prefs[key] = value; \
    } return prefs;";

const SAVE_STORAGE_SCRIPT: &str = "const [key, value] = await dioxus.recv(); \
    localStorage.setItem(key, JSON.stringify(value)); return true;";

/// Sends `true` each time the window narrows past the width where the
/// sidebars stop fitting beside the outline, or widens past it again.
const WATCH_WIDTH_SCRIPT: &str = "const wide = window.matchMedia('(width >= 1180px)'); \
    wide.addEventListener('change', () => dioxus.send(true)); \
    await new Promise(() => {});";

/// Focuses the element whose id it receives once it renders.
const FOCUS_AFTER_RENDER_SCRIPT: &str = "const id = await dioxus.recv(); requestAnimationFrame(() => document.getElementById(id)?.focus()); return true;";

/// Scrolls the element whose id it receives into its scroller once it
/// renders. The block, `start` or `nearest`, comes next: `start` keeps a
/// shelf's heading in view, `nearest` scrolls only as far as an item needs.
const REVEAL_AFTER_RENDER_SCRIPT: &str = "const [id, block] = await dioxus.recv(); \
    const reveal = (tries) => { const element = document.getElementById(id); \
    if (element) element.scrollIntoView({ block }); \
    else if (tries > 0) requestAnimationFrame(() => reveal(tries - 1)); }; \
    requestAnimationFrame(() => reveal(10)); return true;";

/// Waits as long as the Undo toast stays up. A webview timer works on every
/// renderer, where a Rust timer would need a runtime per platform.
const TOAST_TIMER_SCRIPT: &str =
    "await new Promise((done) => setTimeout(done, 6000)); return true;";

#[component]
pub fn App() -> Element {
    let inbox = use_resource(api::inbox);
    rsx! {
        document::Link { rel: "icon", href: FAVICON }
        document::Stylesheet { href: TAILWIND_CSS }
        document::Script { src: SIDEBAR_MOTION_JS }
        document::Script { src: TOOLTIP_JS }
        document::Script { src: SPLIT_JS }
        match inbox() {
            None => rsx! {},
            Some(Ok(inbox)) => rsx! {
                Shell { inbox }
            },
            Some(Err(error)) => rsx! {
                p { class: "p-5", "Could not load the inbox: {error_message(&error)}" }
            },
        }
    }
}

/// Starts a webview script with its first message.
fn eval_with(script: &str, value: impl serde::Serialize) -> document::Eval {
    let eval = document::eval(script);
    let _ = eval.send(value);
    eval
}

/// Let the script finish even if the caller disappears in the next render.
fn send_eval(script: &'static str, value: impl serde::Serialize + 'static) {
    spawn_forever(async move {
        let _ = eval_with(script, value).join::<bool>().await;
    });
}

/// Saves `value` in the webview's `localStorage` under `key`.
fn save_storage(key: &'static str, value: impl serde::Serialize + 'static) {
    send_eval(SAVE_STORAGE_SCRIPT, (key, value));
}

/// Move focus only while the caller is still mounted.
fn focus_after_render(dom_id: impl AsRef<str> + 'static) {
    spawn(async move {
        let _ = eval_with(FOCUS_AFTER_RENDER_SCRIPT, dom_id.as_ref())
            .join::<bool>()
            .await;
    });
}

/// Scrolls the element with id `id` into view once it renders; `block` is
/// `start` or `nearest`, as [`REVEAL_AFTER_RENDER_SCRIPT`] takes it.
fn reveal(id: String, block: &'static str) {
    send_eval(REVEAL_AFTER_RENDER_SCRIPT, (id, block));
}

/// Which of two identical animation classes to show so that a change in
/// `value` replays the animation. See [`Phase`].
fn use_replay<T: PartialEq + Clone + 'static>(value: T) -> Phase {
    let initial = value.clone();
    let replay = use_hook(|| Rc::new(RefCell::new(Replay::new(initial))));
    replay.borrow_mut().observe(value)
}

/// The message of a server error, without the transport's prefix
fn error_message(error: &ServerFnError) -> String {
    match error {
        ServerFnError::ServerError { message, .. } => message.clone(),
        other => other.to_string(),
    }
}

fn preference<T: serde::de::DeserializeOwned>(
    prefs: &HashMap<String, String>,
    key: &str,
) -> Option<T> {
    serde_json::from_str(prefs.get(key)?).ok()
}

#[component]
fn Shell(inbox: Inbox) -> Element {
    let mut state = use_app_state(inbox);
    use_future(move || async move {
        let keys = [
            TAB_ORDER_KEY,
            SHELVES_KEY,
            PINS_KEY,
            PANELS_KEY,
            PRESETS_KEY,
            KEYMAP_KEY,
        ];
        let prefs = eval_with(LOAD_PREFS_SCRIPT, keys)
            .join::<HashMap<String, String>>()
            .await
            .unwrap_or_default();
        state
            .tab_orders
            .set(preference(&prefs, TAB_ORDER_KEY).unwrap_or_default());
        state
            .shelves
            .set(Some(preference(&prefs, SHELVES_KEY).unwrap_or_default()));
        let pins = preference(&prefs, PINS_KEY).unwrap_or_default();
        state.pins.set(Some(navigator::sanitize_pins(pins)));
        state
            .panels
            .set(Some(preference(&prefs, PANELS_KEY).unwrap_or_default()));
        if let Some(stored) = preference(&prefs, PRESETS_KEY) {
            state.snooze_presets.set(presets::sanitize(stored));
        }
        if let Some(stored) = preference(&prefs, KEYMAP_KEY) {
            state.shortcuts.load(Keymap::from_stored(&stored));
        }
    });
    // A drawer left open would come back over the outline the next time the
    // window narrows, so crossing the width closes it.
    use_future(move || async move {
        let mut watch = document::eval(WATCH_WIDTH_SCRIPT);
        while watch.recv::<bool>().await.is_ok() {
            state.close_drawer();
        }
    });
    use_shortcuts();
    // Live updates: in-process desktop waits directly on the sync service
    // watch channel with no 25-second timeout; remote clients long-poll.
    // Either way a restarted backend's inbox arrives at once.
    use_future(move || async move {
        #[cfg(feature = "server")]
        {
            let backends = backend::backends().await;
            loop {
                let (generation, since) = {
                    let inbox = state.inbox.peek();
                    (inbox.generation, inbox.revision)
                };
                state.receive(backends.next_change(generation, since).await);
            }
        }
        #[cfg(not(feature = "server"))]
        loop {
            let (generation, since) = {
                let inbox = state.inbox.peek();
                (inbox.generation, inbox.revision)
            };
            match api::wait_for_change(generation, since).await {
                Ok(Some(inbox)) => state.receive(inbox),
                Ok(None) => {}
                Err(error) => {
                    let mut notice = state.notice;
                    notice.set(Some(format!(
                        "Live updates stopped: {}",
                        error_message(&error)
                    )));
                    break;
                }
            }
        }
    });
    rsx! {
        div { class: "flex h-screen flex-col overflow-hidden bg-canvas text-[13px] leading-[1.45] text-text",
            if cfg!(all(feature = "desktop", target_os = "macos")) {
                TitleBar {}
            }
            Workspace {}
        }
    }
}

/// The outline between the sidebars, with the Settings screen over them
/// while it is open
#[component]
fn Workspace() -> Element {
    let state = use_context::<AppState>();
    // The inbox also waits while a save restarts the backend after Settings
    // closes, so no action reaches the backend being replaced.
    let covered = (state.settings.open)() || state.settings.busy();
    rsx! {
        div { class: "relative flex min-h-0 flex-1 flex-col",
            Desk { covered }
            SettingsSlot {}
        }
    }
}

/// The outline between the sidebars, inert while the Settings screen
/// `covered` it. It stays mounted, so it keeps its scroll position and
/// drafts, and stacks its menus, dialogs and drawers within itself, so none
/// shows over the settings.
#[component]
fn Desk(covered: bool) -> Element {
    let state = use_context::<AppState>();
    // An open drawer covers the outline, so nothing under it takes focus or
    // is read by the dwell.
    let under_drawer = state.drawer.read().is_some();
    rsx! {
        div {
            class: "isolate flex min-h-0 flex-1",
            "inert": covered.then_some("true"),
            Navigator {}
            div {
                class: "flex min-w-0 flex-1 flex-col",
                "inert": under_drawer.then_some("true"),
                main {
                    class: "min-h-0 flex-1 overflow-y-auto",
                    "data-motion-scroll": "",
                    Outline {}
                }
                Shelves {}
            }
            Rail {}
            DrawerBackdrop {}
        }
    }
}

#[cfg(test)]
mod tests;
