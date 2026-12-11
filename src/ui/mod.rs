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

use std::future::Future;

use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::api::{self, Inbox, StandupDraft};
use crate::domain::{Action, NoteId, Thread, ThreadId};
use crate::ui::sidebar::Sidebar;
use crate::ui::thread_panel::ThreadPanel;

const FAVICON: Asset = asset!("/assets/favicon.ico");
const TAILWIND_CSS: Asset = asset!("/assets/tailwind.css");

#[component]
pub fn App() -> Element {
    let inbox = use_resource(api::inbox);
    rsx! {
        document::Link { rel: "icon", href: FAVICON }
        document::Stylesheet { href: TAILWIND_CSS }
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

/// What the thread panel shows instead of a thread while a standup is open
#[derive(Debug, Clone, PartialEq, Eq)]
enum Standup {
    Closed,
    Drafting,
    Ready(StandupDraft),
}

/// State shared by the sidebar and the thread panel. The server owns the
/// threads; every change goes through a server function and comes back as a
/// newer [`Inbox`].
///
/// Requests run on the root scope so that a row disappearing mid-request does
/// not cancel the change it asked for.
#[derive(Clone, Copy)]
struct AppState {
    inbox: Signal<Inbox>,
    /// `None` shows an empty panel whose composer starts a new note thread.
    selected: Signal<Option<ThreadId>>,
    /// The last failed request, cleared by the next one that succeeds
    notice: Signal<Option<String>>,
    /// A refresh the user asked for is running
    syncing: Signal<bool>,
    /// The action whose request is running
    pending_action: Signal<Option<Action>>,
    standup: Signal<Standup>,
}

impl AppState {
    fn select(mut self, id: Option<ThreadId>) {
        self.selected.set(id);
        self.standup.set(Standup::Closed);
    }

    fn selected_thread(self) -> Option<Thread> {
        let selected = self.selected.read();
        let id = selected.as_ref()?;
        self.inbox
            .read()
            .threads
            .iter()
            .find(|thread| &thread.id == id)
            .cloned()
    }

    /// Shows `inbox` unless a newer one already arrived
    fn receive(mut self, inbox: Inbox) {
        if inbox.revision >= self.inbox.peek().revision {
            self.inbox.set(inbox);
        }
    }

    fn fail(mut self, error: &ServerFnError) {
        self.notice.set(Some(error_message(error)));
    }

    fn finish(mut self, result: Result<Inbox, ServerFnError>) -> bool {
        match result {
            Ok(inbox) => {
                self.notice.set(None);
                self.receive(inbox);
                true
            }
            Err(error) => {
                self.fail(&error);
                false
            }
        }
    }

    fn request(self, request: impl Future<Output = Result<Inbox, ServerFnError>> + 'static) {
        spawn_forever(async move {
            self.finish(request.await);
        });
    }

    fn refresh(mut self) {
        if self.syncing.replace(true) {
            return;
        }
        spawn_forever(async move {
            self.finish(api::refresh().await);
            self.syncing.set(false);
        });
    }

    fn snooze(mut self, id: ThreadId) {
        match time::snooze_until(Timestamp::now(), &TimeZone::system()) {
            Ok(until) => self.request(api::snooze(id, until)),
            Err(error) => self.notice.set(Some(format!("Could not snooze: {error}"))),
        }
    }

    fn settle(self, id: ThreadId) {
        self.request(api::settle(id));
    }

    fn reopen(self, id: ThreadId) {
        self.request(api::clear_mark(id));
    }

    fn perform(mut self, action: Action) {
        if self.pending_action.peek().is_some() {
            return;
        }
        self.pending_action.set(Some(action.clone()));
        spawn_forever(async move {
            self.finish(api::perform_action(action).await);
            self.pending_action.set(None);
        });
    }

    fn edit_note(self, id: NoteId, text: String) {
        self.request(api::edit_note(id, text));
    }

    fn delete_note(self, id: NoteId) {
        self.request(api::delete_note(id));
    }

    /// Attaches a note to `thread`, or starts a new thread with it and
    /// selects that thread. `restore` gets the text back if saving fails.
    fn add_note(
        mut self,
        thread: Option<ThreadId>,
        text: String,
        restore: impl FnOnce(String) + 'static,
    ) {
        spawn_forever(async move {
            match api::add_note(thread.clone(), text.clone()).await {
                Ok(added) => {
                    self.finish(Ok(added.inbox));
                    if thread.is_none() {
                        self.selected.set(Some(ThreadId::for_note(&added.note.id)));
                    }
                }
                Err(error) => {
                    self.fail(&error);
                    restore(text);
                }
            }
        });
    }

    fn draft_standup(mut self) {
        if *self.standup.peek() == Standup::Drafting {
            return;
        }
        self.standup.set(Standup::Drafting);
        spawn_forever(async move {
            let result = api::draft_standup().await;
            // Selecting a thread closes the panel; a late draft stays closed.
            if *self.standup.peek() != Standup::Drafting {
                return;
            }
            match result {
                Ok(draft) => {
                    self.notice.set(None);
                    self.standup.set(Standup::Ready(draft));
                }
                Err(error) => {
                    self.fail(&error);
                    self.standup.set(Standup::Closed);
                }
            }
        });
    }
}

/// The message of a server error, without the transport's prefix
fn error_message(error: &ServerFnError) -> String {
    match error {
        ServerFnError::ServerError { message, .. } => message.clone(),
        other => other.to_string(),
    }
}

#[component]
fn Shell(inbox: Inbox) -> Element {
    let selected = use_signal(|| {
        view::Groups::of(&inbox.threads)
            .inbox
            .first()
            .map(|thread| thread.id.clone())
    });
    let inbox = use_signal(|| inbox);
    let notice = use_signal(|| None);
    let syncing = use_signal(|| false);
    let pending_action = use_signal(|| None);
    let standup = use_signal(|| Standup::Closed);
    let state = use_context_provider(|| AppState {
        inbox,
        selected,
        notice,
        syncing,
        pending_action,
        standup,
    });
    // Live updates: each call returns when the inbox changes, or unchanged
    // after a while, and the loop asks again.
    use_future(move || async move {
        loop {
            let since = state.inbox.peek().revision;
            match api::wait_for_change(since).await {
                Ok(inbox) => state.receive(inbox),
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
        div { class: "flex h-screen overflow-hidden bg-canvas text-[13px] leading-[1.45] text-text",
            Sidebar {}
            ThreadPanel {}
        }
    }
}
