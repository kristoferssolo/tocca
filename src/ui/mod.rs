//! The main screen: a sidebar of threads and the selected thread's contexts.

// `#[component]` derives `Props`, which emits an empty enum for every
// component and trips this lint.
#![allow(clippy::empty_enums)]

mod badge;
mod icons;
mod sidebar;
mod thread_panel;
mod time;
mod view;

use dioxus::prelude::*;
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::api::list_threads;
use crate::domain::{Context, Note, NoteId, Thread, ThreadContext, ThreadId, ThreadState, Turn};
use crate::ui::sidebar::Sidebar;
use crate::ui::thread_panel::ThreadPanel;

const FAVICON: Asset = asset!("/assets/favicon.ico");
const TAILWIND_CSS: Asset = asset!("/assets/tailwind.css");

#[component]
pub fn App() -> Element {
    let threads = use_resource(list_threads);
    rsx! {
        document::Link { rel: "icon", href: FAVICON }
        document::Stylesheet { href: TAILWIND_CSS }
        match threads() {
            None => rsx! {},
            Some(Ok(threads)) => rsx! {
                Shell { threads }
            },
            Some(Err(error)) => rsx! {
                p { class: "p-5", "Could not load threads: {error}" }
            },
        }
    }
}

/// Client-side state shared by the sidebar and the thread panel.
///
/// Snooze, Settle, and notes only change this copy for now; they will go
/// through server functions once the store exists.
#[derive(Clone, Copy)]
struct AppState {
    threads: Signal<Vec<Thread>>,
    /// `None` shows an empty panel whose composer starts a new note thread.
    selected: Signal<Option<ThreadId>>,
}

impl AppState {
    fn select(mut self, id: Option<ThreadId>) {
        self.selected.set(id);
    }

    fn selected_thread(self) -> Option<Thread> {
        let selected = self.selected.read();
        let id = selected.as_ref()?;
        self.threads
            .read()
            .iter()
            .find(|thread| &thread.id == id)
            .cloned()
    }

    fn set_state(mut self, id: &ThreadId, state: impl FnOnce(&Thread) -> ThreadState) {
        let mut threads = self.threads.write();
        if let Some(thread) = threads.iter_mut().find(|thread| &thread.id == id) {
            thread.state = state(thread);
        }
    }

    fn snooze(self, id: &ThreadId) {
        let Ok(until) = time::snooze_until(Timestamp::now(), &TimeZone::system()) else {
            return;
        };
        self.set_state(id, |_| ThreadState::Snoozed { until });
    }

    fn settle(self, id: &ThreadId) {
        let at = Timestamp::now();
        self.set_state(id, |_| ThreadState::Settled { at });
    }

    fn reopen(self, id: &ThreadId) {
        self.set_state(id, view::unmarked_state);
    }

    /// Attaches a note to `thread`, or starts a new thread with it.
    fn add_note(mut self, thread: Option<&ThreadId>, text: String) {
        let now = Timestamp::now();
        let id = NoteId(format!("local-{}", now.as_millisecond()));
        let note = Note {
            id,
            thread: thread.cloned(),
            text,
            created_at: now,
        };
        let mut threads = self.threads.write();
        if let Some(existing) =
            thread.and_then(|id| threads.iter_mut().find(|thread| &thread.id == id))
        {
            existing.contexts.push(ThreadContext {
                context: Context::Note(note),
                turn: Turn::Done,
            });
            return;
        }
        let id = ThreadId::for_note(&note.id);
        threads.push(Thread {
            id: id.clone(),
            title: note.text.clone(),
            project: None,
            contexts: vec![ThreadContext {
                context: Context::Note(note),
                turn: Turn::Mine,
            }],
            state: ThreadState::Inbox,
            actions: Vec::new(),
            updated_at: now,
        });
        drop(threads);
        self.selected.set(Some(id));
    }
}

#[component]
fn Shell(threads: Vec<Thread>) -> Element {
    let selected = use_signal(|| {
        view::Groups::of(&threads)
            .inbox
            .first()
            .map(|thread| thread.id.clone())
    });
    let threads = use_signal(|| threads);
    use_context_provider(|| AppState { threads, selected });
    rsx! {
        div { class: "flex h-screen overflow-hidden bg-canvas text-[13px] leading-[1.45] text-text",
            Sidebar {}
            ThreadPanel {}
        }
    }
}
