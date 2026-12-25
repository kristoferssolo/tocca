//! Inline SVG icons drawn with lucide's 24-unit shapes. They inherit the text
//! colour, so a parent decides whether an icon is lit or dim. Lucide's license is in
//! THIRD-PARTY-NOTICES.txt.

use crate::ui::view::ContextIcon;
use dioxus::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    Ticket,
    PullRequest,
    Review,
    Merged,
    Hash,
    Pencil,
    Clock,
    Hourglass,
    Check,
    ChevronRight,
    More,
    Search,
    Refresh,
    Undo,
    Plus,
    ArrowUp,
    Standup,
    Settings,
    X,
    PanelLeft,
    PanelRight,
    Pin,
    Bell,
    Inbox,
    List,
    Mail,
    CircleX,
    ArrowUpRight,
    Sliders,
    Workflow,
    Keyboard,
}

impl From<ContextIcon> for Glyph {
    fn from(icon: ContextIcon) -> Self {
        match icon {
            ContextIcon::Ticket => Self::Ticket,
            ContextIcon::PullRequest(_) => Self::PullRequest,
            ContextIcon::Review(_) => Self::Review,
            ContextIcon::Merged => Self::Merged,
            ContextIcon::Slack => Self::Hash,
            ContextIcon::Note => Self::Pencil,
        }
    }
}

/// A 14px icon, hidden from assistive technology; label its button instead.
#[component]
pub fn Icon(glyph: Glyph) -> Element {
    rsx! {
        svg {
            class: "shrink-0",
            width: "14",
            height: "14",
            view_box: "0 0 24 24",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "2",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            "aria-hidden": "true",
            {shape(glyph)}
        }
    }
}

fn shape(glyph: Glyph) -> Element {
    match glyph {
        Glyph::Ticket => rsx! {
            rect {
                x: "3",
                y: "3",
                width: "18",
                height: "18",
                rx: "2",
            }
            path { d: "m9 12 2 2 4-4" }
        },
        Glyph::PullRequest => rsx! {
            circle { cx: "18", cy: "18", r: "3" }
            circle { cx: "6", cy: "6", r: "3" }
            path { d: "M13 6h3a2 2 0 0 1 2 2v7" }
            path { d: "M6 9v12" }
        },
        Glyph::Review => rsx! {
            path { d: "M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7-10-7-10-7Z" }
            circle { cx: "12", cy: "12", r: "3" }
        },
        Glyph::Merged => rsx! {
            circle { cx: "18", cy: "18", r: "3" }
            circle { cx: "6", cy: "6", r: "3" }
            path { d: "M6 21V9a9 9 0 0 0 9 9" }
        },
        Glyph::Hash => rsx! {
            path { d: "M4 9h16" }
            path { d: "M4 15h16" }
            path { d: "M10 3 8 21" }
            path { d: "M16 3l-2 18" }
        },
        Glyph::Pencil => rsx! {
            path { d: "M12 20h9" }
            path { d: "M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4Z" }
        },
        Glyph::Clock => rsx! {
            circle { cx: "12", cy: "12", r: "9" }
            path { d: "M12 7v5l3 2" }
        },
        Glyph::Hourglass => rsx! {
            path { d: "M5 22h14" }
            path { d: "M5 2h14" }
            path { d: "M17 22v-4.172a2 2 0 0 0-.586-1.414L12 12l-4.414 4.414A2 2 0 0 0 7 17.828V22" }
            path { d: "M7 2v4.172a2 2 0 0 0 .586 1.414L12 12l4.414-4.414A2 2 0 0 0 17 6.172V2" }
        },
        Glyph::Check => rsx! {
            path { d: "M20 6 9 17l-5-5" }
        },
        Glyph::ChevronRight => rsx! {
            path { d: "m9 6 6 6-6 6" }
        },
        Glyph::Search => rsx! {
            circle { cx: "11", cy: "11", r: "7" }
            path { d: "m20 20-4-4" }
        },
        Glyph::Refresh => rsx! {
            path { d: "M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8" }
            path { d: "M21 3v5h-5" }
            path { d: "M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16" }
            path { d: "M8 16H3v5" }
        },
        Glyph::Undo => rsx! {
            path { d: "M9 14 4 9l5-5" }
            path { d: "M4 9h11a5 5 0 0 1 0 10h-3" }
        },
        Glyph::Standup => rsx! {
            rect {
                x: "8",
                y: "2",
                width: "8",
                height: "4",
                rx: "1",
            }
            path { d: "M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2" }
            path { d: "M12 11h4" }
            path { d: "M12 16h4" }
            path { d: "M8 11h.01" }
            path { d: "M8 16h.01" }
        },
        Glyph::Settings => rsx! {
            path { d: "M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z" }
            circle { cx: "12", cy: "12", r: "3" }
        },
        Glyph::X => rsx! {
            path { d: "M18 6 6 18" }
            path { d: "m6 6 12 12" }
        },
        Glyph::Plus => rsx! {
            path { d: "M5 12h14" }
            path { d: "M12 5v14" }
        },
        Glyph::ArrowUp => rsx! {
            path { d: "M12 19V5" }
            path { d: "m5 12 7-7 7 7" }
        },
        _ => navigator_shape(glyph),
    }
}

/// The sidebar toggles', the navigator's, and the list of work's glyphs
fn navigator_shape(glyph: Glyph) -> Element {
    match glyph {
        Glyph::More => rsx! {
            path { d: "M5 12h.01M12 12h.01M19 12h.01", stroke_width: "3.5" }
        },
        Glyph::PanelLeft => rsx! {
            rect {
                x: "3",
                y: "3",
                width: "18",
                height: "18",
                rx: "2",
            }
            path { d: "M9 3v18" }
        },
        Glyph::PanelRight => rsx! {
            rect {
                x: "3",
                y: "3",
                width: "18",
                height: "18",
                rx: "2",
            }
            path { d: "M15 3v18" }
        },
        Glyph::Pin => rsx! {
            path { d: "M12 17v5" }
            path { d: "M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z" }
        },
        Glyph::Bell => rsx! {
            path { d: "M10.268 21a2 2 0 0 0 3.464 0" }
            path { d: "M3.262 15.326A1 1 0 0 0 4 17h16a1 1 0 0 0 .74-1.673C19.41 13.956 18 12.499 18 8A6 6 0 0 0 6 8c0 4.499-1.411 5.956-2.738 7.326" }
        },
        Glyph::CircleX => rsx! {
            circle { cx: "12", cy: "12", r: "9" }
            path { d: "m15 9-6 6" }
            path { d: "m9 9 6 6" }
        },
        Glyph::ArrowUpRight => rsx! {
            path { d: "M7 7h10v10" }
            path { d: "M7 17 17 7" }
        },
        Glyph::Inbox => rsx! {
            path { d: "M22 12h-6l-2 3h-4l-2-3H2" }
            path { d: "M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z" }
        },
        Glyph::List => rsx! {
            path { d: "M3 6h.01" }
            path { d: "M3 12h.01" }
            path { d: "M3 18h.01" }
            path { d: "M8 6h13" }
            path { d: "M8 12h13" }
            path { d: "M8 18h13" }
        },
        Glyph::Mail => rsx! {
            rect {
                x: "2",
                y: "4",
                width: "20",
                height: "16",
                rx: "2",
            }
            path { d: "m22 7-8.97 5.7a1.94 1.94 0 0 1-2.06 0L2 7" }
        },
        _ => settings_shape(glyph),
    }
}

/// The glyphs only the Settings screen's page list uses
fn settings_shape(glyph: Glyph) -> Element {
    match glyph {
        Glyph::Sliders => rsx! {
            path { d: "M21 5h-7" }
            path { d: "M10 5H3" }
            path { d: "M21 12h-9" }
            path { d: "M8 12H3" }
            path { d: "M21 19h-5" }
            path { d: "M12 19H3" }
            path { d: "M14 3v4" }
            path { d: "M8 10v4" }
            path { d: "M16 17v4" }
        },
        Glyph::Workflow => rsx! {
            rect {
                x: "3",
                y: "3",
                width: "8",
                height: "8",
                rx: "2",
            }
            path { d: "M7 11v4a2 2 0 0 0 2 2h4" }
            rect {
                x: "13",
                y: "13",
                width: "8",
                height: "8",
                rx: "2",
            }
        },
        Glyph::Keyboard => rsx! {
            rect {
                x: "2",
                y: "5",
                width: "20",
                height: "14",
                rx: "2",
            }
            path { d: "M6 9h.01" }
            path { d: "M10 9h.01" }
            path { d: "M14 9h.01" }
            path { d: "M18 9h.01" }
            path { d: "M8 13h.01" }
            path { d: "M12 13h.01" }
            path { d: "M16 13h.01" }
        },
        _ => rsx! {},
    }
}
