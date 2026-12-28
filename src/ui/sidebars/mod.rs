//! The sidebars beside the main pane. The left one, the navigator, lists the
//! work. The right one, hidden until the user asks for it, shows recent
//! activity or the details of the item the user works in. Windows with room
//! show them beside the pane; narrower ones open them over it instead, the
//! right one sooner than the left.

mod left;
mod right;
mod work;

pub use crate::ui::sidebars::{
    left::{LISTS_ID, Navigator, SEARCH_FIELD_ID, SettingsButton, StandupButton},
    right::Rail,
};
use crate::ui::{
    AppState, focus_after_render,
    icons::{Glyph, Icon},
    navigator::Side,
    shortcuts::keymap::Command,
};
use dioxus::prelude::*;

/// The dot before the title of something unread, which a screen reader reads
/// out
#[component]
pub fn UnreadMark(unread: bool) -> Element {
    rsx! {
        if unread {
            span { class: "new-dot", "aria-hidden": "true" }
            span { class: "sr-only", "Unread: " }
        }
    }
}

impl Side {
    const fn panel_id(self) -> &'static str {
        match self {
            Self::Left => "navigator",
            Self::Right => "rail",
        }
    }

    /// The narrow window's button that opens this side's drawer
    pub const fn opener_id(self) -> &'static str {
        match self {
            Self::Left => "navigator-open",
            Self::Right => "rail-open",
        }
    }

    pub const fn closer_id(self) -> &'static str {
        match self {
            Self::Left => "navigator-close",
            Self::Right => "rail-close",
        }
    }

    const fn glyph(self) -> Glyph {
        match self {
            Self::Left => Glyph::PanelLeft,
            Self::Right => Glyph::PanelRight,
        }
    }

    const fn command(self) -> Command {
        match self {
            Self::Left => Command::LeftSidebar,
            Self::Right => Command::RightSidebar,
        }
    }

    /// The classes of the buttons that show while this side fits beside the
    /// pane, and while it opens over it
    const fn button_classes(self) -> (&'static str, &'static str) {
        match self {
            Self::Left => ("nav-wide", "nav-narrow"),
            Self::Right => ("panel-wide", "panel-narrow"),
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Left => "navigation",
            Self::Right => "right sidebar",
        }
    }
}

/// Whether sidebar `side` shows beside the outline, as the user left it
pub fn use_panel_shown(side: Side) -> bool {
    let state = use_context::<AppState>();
    use_memo(move || state.panel_shown(side))()
}

/// The outline header's button that shows sidebar `side`: in a wide window
/// while the user hides it, and in a narrow one always, where it opens the
/// sidebar over the outline. CSS picks the one the window width needs.
#[component]
pub fn ShowPanel(side: Side) -> Element {
    let state = use_context::<AppState>();
    let shown = use_panel_shown(side);
    let drawer = use_memo(move || *state.drawer.read() == Some(side))();
    let label = format!("Show {}", side.name());
    let tip = state.shortcuts.tip(&label, side.command());
    let keys = state.shortcuts.aria(side.command());
    let (wide, narrow) = side.button_classes();
    rsx! {
        if !shown {
            button {
                r#type: "button",
                class: "btn-icon {wide}",
                "data-tip": "{tip}",
                "data-tip-side": "bottom",
                aria_label: "{label}",
                aria_keyshortcuts: keys.clone(),
                aria_controls: side.panel_id(),
                aria_expanded: "false",
                onclick: move |_| state.toggle_panel(side),
                Icon { glyph: side.glyph() }
            }
        }
        button {
            r#type: "button",
            id: side.opener_id(),
            class: "btn-icon {narrow}",
            "data-tip": "{tip}",
            "data-tip-side": "bottom",
            aria_label: "{label}",
            aria_keyshortcuts: keys,
            aria_controls: side.panel_id(),
            aria_expanded: drawer,
            onclick: move |_| {
                state.toggle_drawer(side);
                focus_after_render(side.closer_id());
            },
            Icon { glyph: side.glyph() }
        }
    }
}

/// A sidebar's frame: its header, with the button that hides it, then its
/// content. Escape closes it while it is open over the outline.
#[component]
fn Panel(side: Side, label: String, heading: Element, children: Element) -> Element {
    let state = use_context::<AppState>();
    let shown = use_panel_shown(side);
    let open = use_memo(move || *state.drawer.read())();
    let drawer = open == Some(side);
    // The other sidebar's drawer dims this one, so nothing here takes focus.
    let covered = open.is_some() && !drawer;
    let hide = format!("Hide {}", side.name());
    let hide_tip = state.shortcuts.tip(&hide, side.command());
    let close_drawer = move || {
        state.close_drawer();
        focus_after_render(side.opener_id());
    };
    let (wide, narrow) = side.button_classes();
    rsx! {
        aside {
            id: side.panel_id(),
            class: "side-panel",
            class: if side == Side::Left { "side-left" } else { "side-right" },
            aria_label: "{label}",
            "data-collapsed": (!shown).then_some(""),
            "data-drawer": drawer.then_some(""),
            "inert": covered.then_some("true"),
            onkeydown: move |event| {
                if drawer && event.key() == Key::Escape {
                    close_drawer();
                }
            },
            div { class: "side-head",
                {heading}
                button {
                    r#type: "button",
                    class: "btn-icon {wide} ml-auto",
                    "data-tip": "{hide_tip}",
                    "data-tip-side": "bottom",
                    aria_label: "{hide}",
                    aria_keyshortcuts: state.shortcuts.aria(side.command()),
                    aria_controls: side.panel_id(),
                    aria_expanded: "true",
                    onclick: move |_| state.toggle_panel(side),
                    Icon { glyph: side.glyph() }
                }
                button {
                    r#type: "button",
                    id: side.closer_id(),
                    class: "btn-icon {narrow} ml-auto",
                    "data-tip": "Close",
                    "data-tip-side": "bottom",
                    aria_label: "Close {side.name()}",
                    onclick: move |_| close_drawer(),
                    Icon { glyph: Glyph::X }
                }
            }
            {children}
        }
    }
}

/// What folds away under a heading or an item. It stays mounted while folded,
/// so that it can slide open and closed, but is inert as soon as it closes.
/// `data-open` would mark it as an open menu.
#[component]
fn Fold(open: bool, children: Element) -> Element {
    rsx! {
        div {
            class: "fold",
            "data-unfolded": open.then_some(""),
            "inert": (!open).then_some("true"),
            div { {children} }
        }
    }
}

/// Dims the outline under an open drawer; a click on it closes the drawer.
#[component]
pub fn DrawerBackdrop() -> Element {
    let state = use_context::<AppState>();
    let open = use_memo(move || state.drawer.read().is_some())();
    if !open {
        return rsx! {};
    }
    rsx! {
        div {
            class: "drawer-backdrop",
            "aria-hidden": "true",
            onclick: move |_| state.close_drawer(),
        }
    }
}
