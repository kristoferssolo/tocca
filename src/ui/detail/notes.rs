//! Notes inside a work item and the note composer.

use crate::{
    domain::{Note, Placed, ThreadId},
    ui::{
        AppState,
        detail::header::PlacementButtons,
        icons::{Glyph, Icon},
        time,
        view::ContextIcon,
    },
};
use dioxus::prelude::*;
use jiff::{Timestamp, tz::TimeZone};

/// A note with Edit, Delete, and Move… on hover; Edit swaps the text for
/// an input that saves on Enter and cancels on Escape.
#[component]
pub(super) fn NoteRow(
    icon: ContextIcon,
    note: Note,
    show_icon: bool,
    placed: Option<Placed>,
    context_key: String,
    moving: Signal<bool>,
) -> Element {
    let state = use_context::<AppState>();
    let mut draft = use_signal(|| None::<String>);
    let day = time::day(
        note.created_at,
        Timestamp::now(),
        &TimeZone::system(),
        false,
    );
    let save_id = note.id.clone();
    let delete_id = note.id.clone();
    let original = note.text.clone();
    rsx! {
        div { class: "group flex min-h-[28px] items-center gap-2.5 pt-2 text-muted",
            if show_icon {
                span { class: icon.app_class(),
                    Icon { glyph: icon.into() }
                }
            }
            if let Some(text) = draft() {
                input {
                    class: "min-w-0 flex-1 bg-transparent text-text outline-none",
                    aria_label: "Edit note",
                    autofocus: true,
                    value: "{text}",
                    oninput: move |event| draft.set(Some(event.value())),
                    onkeydown: move |event| match event.key() {
                        Key::Enter => {
                            let text = draft.take().unwrap_or_default();
                            if text.trim() != original.trim() {
                                state.edit_note(save_id.clone(), text);
                            }
                        }
                        Key::Escape => draft.set(None),
                        _ => {}
                    },
                }
            } else {
                span { class: "min-w-0 flex-1 text-text [overflow-wrap:anywhere]", "{note.text}" }
                span { class: "invisible flex items-center group-focus-within:visible group-hover:visible",
                    button {
                        r#type: "button",
                        class: "btn-text",
                        onclick: move |_| draft.set(Some(note.text.clone())),
                        "Edit"
                    }
                    button {
                        r#type: "button",
                        class: "btn-text",
                        onclick: move |_| state.delete_note(delete_id.clone()),
                        "Delete"
                    }
                    PlacementButtons { context_key, placed, moving }
                }
            }
            span { class: "text-xs", "{day}" }
        }
    }
}

/// The note field of item `target`, or of the new-note composer
pub fn composer_id(target: Option<&ThreadId>) -> String {
    target.map_or_else(|| "note-new".to_owned(), |id| format!("note-{id}"))
}

/// Adds a note to `target`, or starts a note thread without one. Escape
/// closes the new-note composer.
#[component]
pub fn Composer(target: Option<ThreadId>, #[props(default)] compact: bool) -> Element {
    let state = use_context::<AppState>();
    let mut text = use_signal(String::new);
    let new_note = target.is_none();
    let placeholder = if compact {
        "Add note"
    } else if target.is_some() {
        "Add a note"
    } else {
        "New note"
    };
    let submit = use_callback({
        let target = target.clone();
        move |()| {
            let note = text.read().trim().to_owned();
            if note.is_empty() {
                return;
            }
            text.set(String::new());
            state.add_note(target.clone(), note, move |unsaved| {
                // The composer may be gone once the request fails.
                if let Ok(mut text) = text.try_write() {
                    *text = unsaved;
                }
            });
        }
    });
    rsx! {
        div {
            class: "flex items-center gap-2 rounded-md border py-0.5 pr-0.5",
            class: if compact { "review-composer" } else { "min-w-[200px] flex-1 border-border-strong bg-control pl-2.5" },
            if compact {
                label { r#for: composer_id(target.as_ref()), class: "cursor-text",
                    Icon { glyph: Glyph::Pencil }
                }
            }
            input {
                id: composer_id(target.as_ref()),
                class: "min-w-0 flex-1 bg-transparent py-1 text-text outline-none placeholder:text-muted",
                aria_label: placeholder,
                placeholder,
                autofocus: target.is_none(),
                value: "{text}",
                oninput: move |event| text.set(event.value()),
                onkeydown: move |event| match event.key() {
                    Key::Enter => submit.call(()),
                    Key::Escape if new_note => {
                        let mut composing = state.composing;
                        composing.set(false);
                    }
                    _ => {}
                },
            }
            button {
                r#type: "button",
                class: "btn-icon",
                "data-tip": "Save note",
                aria_label: "Save note",
                onclick: move |_| submit.call(()),
                Icon { glyph: Glyph::ArrowUp }
            }
        }
    }
}
