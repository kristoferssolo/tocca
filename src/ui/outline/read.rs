//! Read-after-dwell hook and right-click read/unread context menu.

use crate::{
    domain::ThreadId,
    ui::{
        AppState,
        view::{self, Dwell, READ_DWELL_MS},
    },
};
use dioxus::prelude::*;
use jiff::Timestamp;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// Resolves `true` once the element whose id it receives has been on screen
/// in a visible window, and not under the Settings screen, for the
/// milliseconds it receives next, without a break, or `false` when it
/// receives anything after that.
const READ_AFTER_DWELL_SCRIPT: &str = r#"
const [id, ms] = await dioxus.recv();
const panel = document.getElementById(id);
if (!panel) return false;
return await new Promise((done) => {
  let inView = false;
  let timer;
  const covered = () => panel.closest("[inert]") !== null;
  const arm = () => {
    clearTimeout(timer);
    if (inView && document.visibilityState === "visible" && !covered()) {
      timer = setTimeout(() => finish(true), ms);
    }
  };
  const observer = new IntersectionObserver((entries) => {
    inView = entries.some((entry) => entry.isIntersecting);
    arm();
  }, { rootMargin: "-24px 0px" });
  const inert = new MutationObserver(arm);
  const finish = (read) => {
    clearTimeout(timer);
    observer.disconnect();
    inert.disconnect();
    document.removeEventListener("visibilitychange", arm);
    done(read);
  };
  observer.observe(panel);
  inert.observe(document.body, { attributes: true, attributeFilter: ["inert"], subtree: true });
  document.addEventListener("visibilitychange", arm);
  dioxus.recv().then(() => finish(false));
});
"#;

/// Waits for the shown contexts `keys` of item `id` to stay on screen in
/// `panel` for a moment, then marks the unread ones read, so clicking
/// through tabs, or an item left open while scrolled away or in a hidden
/// window, does not read them. New activity from others starts the wait
/// again, and a tab marked unread by hand during the wait stays unread.
pub fn use_read_after_dwell(
    id: ThreadId,
    panel: String,
    keys: Vec<String>,
    activity: Option<Timestamp>,
) {
    let state = use_context::<AppState>();
    let dwell = use_hook(|| Rc::new(RefCell::new(Dwell::default())));
    let waiting = use_hook(|| Rc::new(Cell::new(None::<document::Eval>)));
    let dropped = Rc::clone(&waiting);
    use_drop(move || stop_waiting(&dropped));
    use_effect(use_reactive!(|(keys, activity)| {
        let _ = activity;
        let serial = dwell.borrow_mut().show(keys, &state.hand_unread.peek());
        stop_waiting(&waiting);
        let wait = document::eval(READ_AFTER_DWELL_SCRIPT);
        let _ = wait.send((&panel, READ_DWELL_MS));
        waiting.set(Some(wait));
        let dwell = Rc::clone(&dwell);
        let id = id.clone();
        spawn(async move {
            if !matches!(wait.join::<bool>().await, Ok(true)) {
                return;
            }
            let Some(due) = dwell.borrow().due(serial, &state.hand_unread.peek()) else {
                return;
            };
            let seen = view::unread_activity(
                state
                    .inbox
                    .peek()
                    .threads
                    .iter()
                    .filter(|thread| thread.id == id)
                    .map(AsRef::as_ref),
                |key| due.iter().any(|due| due == key),
            );
            state.mark_read(seen);
        });
    }));
}

/// Ends the pending wait in `waiting`, if any, so its page observers go away
fn stop_waiting(waiting: &Cell<Option<document::Eval>>) {
    if let Some(wait) = waiting.take() {
        let _ = wait.send(());
    }
}

/// Mark read or Mark unread for a work item or a tab, at the pointer.
/// Escape or a click elsewhere closes it.
#[component]
pub(super) fn ReadMenu() -> Element {
    let state = use_context::<AppState>();
    let Some(menu) = state.menu.read().clone() else {
        return rsx! {};
    };
    let label = if menu.unread {
        "Mark read"
    } else {
        "Mark unread"
    };
    rsx! {
        div {
            class: "fixed inset-0 z-20",
            onclick: move |_| state.close_menu(),
            oncontextmenu: move |event| {
                event.prevent_default();
                state.close_menu();
            },
        }
        div {
            class: "read-menu",
            role: "menu",
            // Stays inside the window near its right and bottom edges: 144px and
            // 40px are the menu's width and height with a small margin
            style: "left: min({menu.x}px, calc(100vw - 144px)); top: min({menu.y}px, calc(100vh - 40px))",
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    state.close_menu();
                }
            },
            button {
                r#type: "button",
                role: "menuitem",
                autofocus: true,
                onclick: move |_| {
                    state.close_menu();
                    if menu.unread {
                        let wanted = |key: &str| menu.contexts.iter().any(|wanted| wanted == key);
                        let seen = view::unread_activity(
                            state.inbox.peek().threads.iter().map(AsRef::as_ref),
                            wanted,
                        );
                        state.mark_read(seen);
                    } else {
                        state.mark_unread(menu.contexts.clone());
                    }
                },
                "{label}"
            }
        }
    }
}
