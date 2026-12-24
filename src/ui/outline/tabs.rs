//! Side tab buttons and drag-to-reorder state for expanded work items.

use crate::{
    domain::ThreadId,
    ui::{
        AppState,
        detail::QuickDoneButton,
        focus_after_render,
        icons::{Glyph, Icon},
        shortcuts::keymap::Command,
        view::{self, Tab},
    },
};
use dioxus::prelude::*;
use std::sync::Arc;

/// The side tab `key` of item `id`
pub fn tab_id(id: &ThreadId, key: &str) -> String {
    format!("tab-{id}-{key}")
}

/// A side tab drag in progress. While it lasts the tabs show `preview`, the
/// order a drop would save, so the other tabs slide aside under the pointer.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct TabDrag {
    /// The dragged tab's key.
    pub(super) dragging: Signal<Option<String>>,
    /// The order to save on a drop, once the dragged tab has moved.
    pub(super) preview: Signal<Option<Vec<String>>>,
    /// The tab the pointer last entered. A tab that just gave up its place
    /// slides away under the pointer, and entering it then must not move the
    /// dragged tab back.
    pub(super) over: Signal<Option<String>>,
}

impl TabDrag {
    fn start(mut self, key: String) {
        self.preview.set(None);
        self.over.set(None);
        self.dragging.set(Some(key));
    }

    /// Shows the dragged tab in the place of `target`, the tab under the
    /// pointer. `shown` is the order last rendered; a preview not yet on
    /// screen takes its place.
    fn enter(mut self, target: &str, shown: &[String], saved: Option<&[String]>) {
        let Some(moved) = self.dragging.peek().clone() else {
            return;
        };
        if self.over.peek().as_deref() == Some(target) {
            return;
        }
        self.over.set(Some(target.to_owned()));
        if moved == target {
            return;
        }
        let base = self.preview.peek().clone();
        let shown = base.as_deref().unwrap_or(shown);
        self.preview
            .set(Some(view::move_tab(shown, saved, &moved, Some(target))));
    }

    /// Ends the drag, returning the order to save if the dragged tab moved.
    pub(super) fn finish(mut self) -> Option<Vec<String>> {
        self.dragging.set(None);
        self.over.set(None);
        self.preview.take()
    }
}

/// One side tab. Arrow keys, Home, and End move between tabs and open them;
/// Alt with an arrow key moves the tab itself, as does dragging it. A drag
/// shows the new order as it goes; the side column saves it on the drop.
/// Hovering a tab shows its quick Done button.
#[component]
pub(super) fn TabButton(
    thread: ThreadId,
    tab: Tab,
    dom_id: String,
    panel: String,
    selected: bool,
    index: usize,
    all: Arc<[(String, String)]>,
    saved: Option<Arc<[String]>>,
    drag: TabDrag,
) -> Element {
    let state = use_context::<AppState>();
    let click_thread = thread.clone();
    let click_key = tab.key.clone();
    let drag_key = tab.key.clone();
    let drag_check = tab.key.clone();
    let enter_key = tab.key.clone();
    let enter_all = Arc::clone(&all);
    let enter_saved = saved.clone();
    let menu_tab_key = tab.key.clone();
    let keys = state.shortcuts.aria(Command::ToggleRead).map_or_else(
        || "Alt+ArrowUp Alt+ArrowDown".to_owned(),
        |toggle| format!("Alt+ArrowUp Alt+ArrowDown {toggle}"),
    );
    let unread = tab.unread;
    let is_dragged =
        use_memo(move || drag.dragging.read().as_deref() == Some(drag_check.as_str()))();
    let hint = if tab.title == tab.label {
        None
    } else {
        Some(tab.title.clone())
    };
    let quick_key = tab.key.clone();
    rsx! {
        div {
            class: "work-tab-item",
            style: "--tab-tint: var(--color-{tab.icon.tint()})",
            ondragenter: move |_| {
                let shown = enter_all.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>();
                drag.enter(&enter_key, &shown, enter_saved.as_deref());
            },
            button {
                r#type: "button",
                role: "tab",
                id: "{dom_id}",
                class: "work-tab",
                class: if is_dragged { "work-tab-dragged" },
                "data-tip": hint,
                aria_selected: selected,
                aria_controls: "{panel}",
                aria_keyshortcuts: "{keys}",
                tabindex: if selected { "0" } else { "-1" },
                draggable: "true",
                ondragstart: move |_| drag.start(drag_key.clone()),
                // A drop on the side column has saved the order by now; any
                // other end puts the tabs back.
                ondragend: move |_| {
                    drag.finish();
                },
                onclick: move |_| state.choose_tab(click_thread.clone(), click_key.clone()),
                oncontextmenu: move |event| {
                    event.prevent_default();
                    let at = event.client_coordinates();
                    state.open_menu(at.x, at.y, view::tab_readable_keys(&menu_tab_key), unread);
                },
                onkeydown: move |event| {
                    let key = event.key();
                    let back = matches!(key, Key::ArrowUp | Key::ArrowLeft);
                    let forward = matches!(key, Key::ArrowDown | Key::ArrowRight);
                    if event.modifiers().contains(Modifiers::ALT) && (back || forward) {
                        event.prevent_default();
                        let shown = all.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>();
                        let order = view::step_tab(&shown, saved.as_deref(), &tab.key, back);
                        state.order_tabs(thread.clone(), order);
                        focus_after_render(dom_id.clone());
                        return;
                    }
                    let last = all.len().saturating_sub(1);
                    let target = match key {
                        _ if forward && index >= last => 0,
                        _ if forward => index.saturating_add(1),
                        _ if back && index == 0 => last,
                        _ if back => index.saturating_sub(1),
                        Key::Home => 0,
                        Key::End => last,
                        _ => return,
                    };
                    event.prevent_default();
                    let Some((key, dom_id)) = all.get(target).cloned() else {
                        return;
                    };
                    state.choose_tab(thread.clone(), key);
                    focus_after_render(dom_id);
                },
                span { class: "{tab.icon.app_class()}",
                    Icon { glyph: tab.icon.into() }
                }
                span { class: "work-tab-label", "{tab.label}" }
                if let Some(blocked) = &tab.blocked {
                    span { class: "work-tab-blocked", "data-tip": "{blocked}", "Blocked" }
                    span { class: "sr-only", ", {blocked}" }
                }
                if tab.unread {
                    span {
                        class: "new-dot work-tab-unread",
                        "aria-hidden": "true",
                    }
                    span { class: "sr-only", ", unread" }
                } else if tab.done {
                    span { class: "work-tab-done text-ok",
                        Icon { glyph: Glyph::Check }
                    }
                    span { class: "sr-only", ", done" }
                }
            }
            if let Some(quick) = tab.quick_done {
                QuickDoneButton {
                    context_key: quick_key,
                    quick,
                    class: "work-tab-quick",
                    focusable: false,
                }
            }
        }
    }
}
