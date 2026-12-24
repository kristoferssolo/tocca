//! The list of requests, the divider, and the selected request beside it.

use crate::ui::{
    AppState,
    attention::{
        reading::{PANE_ID, ReadingPane},
        requests::{Group, Kind, Request},
        selection::row_id,
    },
    icons::{Glyph, Icon},
    shortcuts::keymap::Command,
    time, view,
};
use dioxus::prelude::*;
use jiff::Timestamp;

const LIST_ID: &str = "attention-list";

/// The requests in their groups, beside the selected one. A narrow window
/// shows one of the two at a time.
#[component]
pub fn AttentionSplit() -> Element {
    let state = use_context::<AppState>();
    let grouped = use_memo(move || {
        let requests = state.attention.shown.read();
        Group::ALL
            .into_iter()
            .filter_map(|group| {
                let found = requests
                    .iter()
                    .filter(|request| request.kind.group() == group)
                    .cloned()
                    .collect::<Vec<_>>();
                (!found.is_empty()).then_some((group, found))
            })
            .collect::<Vec<_>>()
    });
    let grouped = grouped.read();
    if grouped.is_empty() {
        let empty = if (state.unread_only)() {
            "Nothing unread."
        } else {
            "Nothing needs you."
        };
        return rsx! {
            p { class: "px-1 py-6 text-muted", "{empty}" }
        };
    }
    let reading = (state.attention.reading)();
    let now = Timestamp::now();
    rsx! {
        div { class: "attention-split", "data-reading": reading.then_some(""),
            div { id: LIST_ID, class: "attention-list",
                for (group, found) in grouped.iter() {
                    section { key: "{group.title()}", aria_label: group.title(),
                        h2 { class: "attention-group",
                            "{group.title()}"
                            span { class: "nav-count", "{found.len()}" }
                        }
                        for request in found.iter() {
                            RequestRow {
                                key: "{request.id}",
                                age: time::age(request.at, now),
                                request: request.clone(),
                            }
                        }
                    }
                }
            }
            // assets/split.js moves it and keeps its value current.
            div {
                class: "attention-divider",
                role: "separator",
                tabindex: "0",
                aria_orientation: "vertical",
                aria_label: "Width of the list",
                aria_controls: LIST_ID,
                aria_valuenow: "48",
                aria_valuemin: "0",
                aria_valuemax: "100",
                "data-split": "",
            }
            ReadingPane {}
        }
    }
}

/// One request: who asks or what to do, where, and what they wrote.
#[component]
fn RequestRow(request: Request, age: String) -> Element {
    let state = use_context::<AppState>();
    let selected_id = request.id.clone();
    let current =
        use_memo(move || state.attention.selected.read().as_deref() == Some(selected_id.as_str()))(
        );
    let Request {
        id,
        kind,
        thread,
        context,
        icon,
        title,
        place,
        ticket,
        lines,
        more,
        unread,
        ..
    } = request;
    let (tint, glyph) = match kind {
        Kind::FixChecks => ("text-pr-closed", Glyph::CircleX),
        Kind::FollowUp => ("text-blue", Glyph::Bell),
        _ => (icon.app_class(), icon.into()),
    };
    let step = match kind.group() {
        Group::Respond => "",
        Group::Act => "request-step request-act",
        Group::Continue => "request-step",
    };
    let open_id = id.clone();
    let item = thread.id.clone();
    rsx! {
        button {
            r#type: "button",
            id: row_id(&id),
            class: "request",
            class: "{step}",
            "data-item": "{item}",
            "data-request": "{id}",
            aria_pressed: current,
            aria_controls: PANE_ID,
            aria_keyshortcuts: state.shortcuts.aria(Command::ToggleRead),
            onclick: move |_| state.read_request(&open_id),
            oncontextmenu: move |event| {
                event.prevent_default();
                let at = event.client_coordinates();
                state.open_menu(at.x, at.y, view::readable_keys(&thread, [context]), unread);
            },
            span { class: "request-icon {tint}",
                Icon { glyph }
            }
            span { class: "request-head",
                b {
                    if unread {
                        span { class: "new-dot", "aria-hidden": "true" }
                        span { class: "sr-only", "Unread: " }
                    }
                    "{title}"
                }
                if let Some(place) = place {
                    span { class: "request-place", "{place}" }
                }
                if let Some(ticket) = ticket {
                    span { class: "request-key", "{ticket}" }
                }
                span { class: "request-age", "{age}" }
            }
            for line in lines {
                span { class: "request-line",
                    if let Some(author) = line.author {
                        span { class: "text-muted", "{author}: " }
                    }
                    "{line.text}"
                }
            }
            if more > 0 {
                span { class: "request-line text-muted", "{more} more" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{Thread, ThreadState},
        ui::{
            attention::requests,
            tests::{Screen, fixture_threads},
            view::Section,
        },
    };
    use claims::{assert_none, assert_some};

    #[test]
    fn the_app_opens_on_what_needs_the_user() {
        let mut screen = Screen::start(fixture_threads());
        let html = screen.after(|_| {});

        assert_eq!(*screen.state.section.peek(), Section::Attention);
        assert!(html.contains(">Needs attention</h1>"), "{html}");
        for group in Group::ALL {
            let section = format!(r#"<section aria-label="{}">"#, group.title());
            assert!(html.contains(&section), "{section}: {html}");
        }
        let immediate = requests::immediate(&screen.state.attention.requests.peek());
        assert!(
            immediate < screen.shown().len(),
            "ongoing work is not counted"
        );
        let (_, after_title) = assert_some!(html.split_once(">Needs attention</h1>"));
        let (count, _) = assert_some!(after_title.split_once("</span>"));
        assert!(count.ends_with(&format!(">{immediate}")), "{count}");
        assert!(html.contains("Should a hold expire on its own after 30 days?"));
        assert!(html.contains("Can the test cover both EUR and SEK accounts?"));
    }

    #[test]
    fn an_empty_list_says_so() {
        let threads = fixture_threads()
            .into_iter()
            .map(|thread| Thread {
                state: ThreadState::Settled {
                    at: Timestamp::UNIX_EPOCH,
                },
                ..thread
            })
            .collect();
        let mut screen = Screen::start(threads);
        let html = screen.after(|_| {});
        assert!(html.contains("Nothing needs you."), "{html}");
        assert_none!(screen.active());
    }
}
