//! The Settings screen's pages and the list that switches between them

use crate::{
    settings::Section,
    ui::{
        AppState,
        icons::{Glyph, Icon},
    },
};
use dioxus::prelude::*;

/// One page of the Settings screen
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// A section of config.toml
    Config(Section),
    Snooze,
    Keybindings,
}

impl Default for Page {
    fn default() -> Self {
        Self::Config(Section::General)
    }
}

impl Page {
    /// The pages about tocca itself, in the order the list shows them
    pub const APP: [Self; 5] = [
        Self::Config(Section::General),
        Self::Config(Section::Workflow),
        Self::Snooze,
        Self::Config(Section::Standup),
        Self::Keybindings,
    ];

    /// The pages that each connect one source
    pub const SOURCES: [Self; 3] = [
        Self::Config(Section::Jira),
        Self::Config(Section::GitHub),
        Self::Config(Section::Slack),
    ];

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Config(section) => section.title(),
            Self::Snooze => "Snooze",
            Self::Keybindings => "Keybindings",
        }
    }

    const fn glyph(self) -> Glyph {
        match self {
            Self::Config(Section::General) => Glyph::Sliders,
            Self::Config(Section::Jira) => Glyph::Ticket,
            Self::Config(Section::GitHub) => Glyph::PullRequest,
            Self::Config(Section::Slack) => Glyph::Hash,
            Self::Config(Section::Workflow) => Glyph::Workflow,
            Self::Config(Section::Standup) => Glyph::Standup,
            Self::Snooze => Glyph::Clock,
            Self::Keybindings => Glyph::Keyboard,
        }
    }
}

/// The list of pages. A page with problems shows how many, so one that is
/// not open cannot hide why a save failed
#[component]
pub fn PageList() -> Element {
    rsx! {
        nav { class: "settings-nav", aria_label: "Settings sections",
            for page in Page::APP {
                PageItem { key: "{page.title()}", page }
            }
            h2 { class: "side-subtitle", "Sources" }
            for page in Page::SOURCES {
                PageItem { key: "{page.title()}", page }
            }
        }
    }
}

#[component]
fn PageItem(page: Page) -> Element {
    let settings = use_context::<AppState>().settings;
    let current = use_memo(move || *settings.page.read() == page)();
    let problems = use_memo(move || settings.problems_on(page))();
    rsx! {
        button {
            r#type: "button",
            class: "nav-item",
            aria_current: if current { "page" },
            onclick: move |_| settings.go_to(page),
            Icon { glyph: page.glyph() }
            span { class: "min-w-0 flex-1 truncate", "{page.title()}" }
            if problems > 0 {
                span { class: "settings-error tabular-nums",
                    "{problems}"
                    span { class: "sr-only", " to fix" }
                }
            }
        }
    }
}
