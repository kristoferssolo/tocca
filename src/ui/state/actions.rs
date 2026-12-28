//! Server-backed mutations, read/unread state, sync updates, undo toast, and notes.

use crate::{
    api::{self, Inbox},
    domain::{Action, ContextStatus, NoteId, ThreadId},
    ui::{
        TOAST_TIMER_SCRIPT, error_message, shortcuts,
        state::{AppState, PrKey, Starting},
        view::{self, Section, Undo},
    },
};
use dioxus::{core::spawn_forever, prelude::*};
use jiff::Timestamp;

impl AppState {
    /// Sets whose move a context is, or hands it back to tocca with `None`.
    pub(in crate::ui) fn set_status(mut self, context: String, status: Option<ContextStatus>) {
        if self.pending_status.peek().is_some() {
            return;
        }
        self.pending_status.set(Some(context.clone()));
        spawn_forever(async move {
            self.finish(api::set_context_status(context, status).await);
            self.pending_status.set(None);
        });
    }

    /// Marks the source `context` done and offers Undo under `text`, with
    /// what `returns` it. Undo `restores` the status the user had set there by
    /// hand, which may be all that asked.
    pub(in crate::ui) fn done_with(
        mut self,
        context: String,
        restores: Option<ContextStatus>,
        text: String,
        returns: Option<&'static str>,
    ) {
        if self.pending_status.peek().is_some() {
            return;
        }
        self.pending_status.set(Some(context.clone()));
        spawn_forever(async move {
            let request = api::set_context_status(context.clone(), Some(ContextStatus::Done));
            let done = self.finish(request.await);
            self.pending_status.set(None);
            if done {
                self.offer_undo(text, returns, Undo::Source { context, restores });
            }
        });
    }

    /// Takes up item `id`. A failure stays on the item until the next try.
    pub(in crate::ui) fn start(mut self, id: ThreadId) {
        let next = self.shortcuts.take_successor(&id);
        if self.starting.peek().get(&id) == Some(&Starting::Pending) {
            return;
        }
        self.starting.write().insert(id.clone(), Starting::Pending);
        spawn_forever(async move {
            match api::start(id.clone()).await {
                Ok(inbox) => {
                    self.starting.write().remove(&id);
                    self.finish(Ok(inbox));
                    if let Some(next) = next {
                        shortcuts::focus_successor(id, &next);
                    }
                }
                Err(error) => {
                    self.starting
                        .write()
                        .insert(id, Starting::Failed(error_message(&error)));
                }
            }
        });
    }

    /// Marks each context in `seen` read through the activity the user saw
    /// in it, as [`view::unread_activity`] gives it
    pub(in crate::ui) fn mark_read(self, seen: Vec<(String, Option<Timestamp>)>) {
        if seen.is_empty() {
            return;
        }
        self.hold_seen(&seen);
        self.request(api::mark_read(seen));
    }

    /// Holds the open items with a context in `seen`, so an unread list
    /// keeps them while the user still reads them.
    pub(in crate::ui) fn hold_seen(mut self, seen: &[(String, Option<Timestamp>)]) {
        let expanded = self.expanded.peek();
        if expanded.is_empty() {
            return;
        }
        let touched = {
            let held = self.held.peek();
            self.inbox
                .peek()
                .threads
                .iter()
                .filter(|thread| expanded.contains(&thread.id) && !held.contains(&thread.id))
                .filter(|thread| {
                    thread.contexts.iter().any(|context| {
                        let key = context.context.key();
                        seen.iter().any(|(seen, _)| *seen == key)
                    })
                })
                .map(|thread| thread.id.clone())
                .collect::<Vec<_>>()
        };
        if !touched.is_empty() {
            self.held.write().extend(touched);
        }
    }

    /// Marks the contexts with `contexts` unread until the user reads them
    /// again
    pub(in crate::ui) fn mark_unread(mut self, contexts: Vec<String>) {
        if contexts.is_empty() {
            return;
        }
        self.hand_unread.write().mark(&contexts);
        self.request(api::mark_unread(contexts));
    }

    /// Marks every unread context read through what the user sees now
    pub(in crate::ui) fn mark_all_read(self) {
        let seen =
            view::unread_activity(self.inbox.peek().threads.iter().map(AsRef::as_ref), |_| {
                true
            });
        self.mark_read(seen);
    }

    /// Shows `inbox` only when it is strictly newer than the current one: from
    /// a newer backend, or a newer revision of the same one
    pub(in crate::ui) fn receive(mut self, inbox: Inbox) {
        let newer = {
            let current = self.inbox.peek();
            (inbox.generation, inbox.revision) > (current.generation, current.revision)
        };
        if newer {
            self.on_inbox_update(|| self.inbox.set(inbox));
        }
    }

    pub(in crate::ui) fn thread_title(self, id: &ThreadId) -> String {
        self.inbox
            .peek()
            .threads
            .iter()
            .find(|thread| thread.id == *id)
            .map_or_else(|| "thread".to_owned(), |thread| thread.title.clone())
    }

    pub(in crate::ui) fn fail(mut self, error: &ServerFnError) {
        self.notice.set(Some(error_message(error)));
    }

    pub(in crate::ui) fn finish(mut self, result: Result<Inbox, ServerFnError>) -> bool {
        match result {
            Ok(inbox) => {
                if self.notice.peek().is_some() {
                    self.notice.set(None);
                }
                self.receive(inbox);
                true
            }
            Err(error) => {
                self.fail(&error);
                false
            }
        }
    }

    pub(in crate::ui) fn request(
        self,
        request: impl Future<Output = Result<Inbox, ServerFnError>> + 'static,
    ) {
        spawn_forever(async move {
            self.finish(request.await);
        });
    }

    pub(in crate::ui) fn refresh(mut self) {
        if self.syncing.replace(true) {
            return;
        }
        spawn_forever(async move {
            self.finish(api::refresh().await);
            self.syncing.set(false);
        });
    }

    pub(in crate::ui) fn settle(self, id: ThreadId) {
        let title = self.thread_title(&id);
        let text = format!("Settled {title}");
        self.mark(api::settle(id.clone()), id, text, Some(view::ITEM_RETURNS));
    }

    /// Runs a snooze, wait, or settle request and offers Undo once it
    /// succeeds, with what `returns` the item.
    pub(in crate::ui) fn mark(
        self,
        request: impl Future<Output = Result<Inbox, ServerFnError>> + 'static,
        id: ThreadId,
        text: String,
        returns: Option<&'static str>,
    ) {
        let next = self.shortcuts.take_successor(&id);
        spawn_forever(async move {
            if !self.finish(request.await) {
                return;
            }
            if let Some(next) = next {
                shortcuts::focus_successor(id.clone(), &next);
            }
            self.offer_undo(text, returns, Undo::Item(id));
        });
    }

    /// Shows the Undo toast for as long as it stays up.
    fn offer_undo(mut self, text: String, returns: Option<&'static str>, undo: Undo) {
        let serial = self.toast.write().show(text, returns, undo);
        spawn_forever(async move {
            let _ = document::eval(TOAST_TIMER_SCRIPT).join::<bool>().await;
            self.toast.write().expire(serial);
        });
    }

    /// Takes back what the Undo toast offers: the item returns to the inbox,
    /// or the source to the status it had.
    pub(in crate::ui) fn undo(mut self) {
        let undo = self.toast.write().undo();
        match undo {
            Some(Undo::Item(id)) => self.reopen(id),
            Some(Undo::Source { context, restores }) => self.set_status(context, restores),
            None => {}
        }
    }

    pub(in crate::ui) fn reopen(self, id: ThreadId) {
        let next = self.shortcuts.take_successor(&id);
        spawn_forever(async move {
            let reopened = self.finish(api::clear_mark(id.clone()).await);
            if reopened && let Some(next) = next {
                shortcuts::focus_successor(id, &next);
            }
        });
    }

    /// Runs `action`, chosen on pull request `from` when it carries the
    /// reviewers picked there
    pub(in crate::ui) fn perform(mut self, action: Action, from: Option<PrKey>) {
        if self.pending_action.peek().is_some() {
            return;
        }
        self.pending_action.set(Some(action.clone()));
        let sent = from.and_then(|from| self.reviewers.sent_from(from));
        spawn_forever(async move {
            if self.finish(api::perform_action(action).await)
                && let Some(sent) = sent
            {
                self.reviewers.forget(sent);
            }
            self.pending_action.set(None);
        });
    }

    /// Moves the context `key` into the work item `target`, or into one of
    /// its own for `None`, and shows that work item open
    pub(in crate::ui) fn move_context(self, key: String, target: Option<ThreadId>) {
        let shown = target
            .clone()
            .unwrap_or_else(|| ThreadId::from_stored(key.clone()));
        spawn_forever(async move {
            if self.finish(api::move_context(key, target).await) {
                self.open(shown);
            }
        });
    }

    /// Takes back how the user placed the context `key`
    pub(in crate::ui) fn clear_placement(self, key: String) {
        self.request(api::clear_placement(key));
    }

    pub(in crate::ui) fn edit_note(self, id: NoteId, text: String) {
        self.request(api::edit_note(id, text));
    }

    pub(in crate::ui) fn delete_note(self, id: NoteId) {
        self.request(api::delete_note(id));
    }

    /// Attaches a note to `thread`, or starts a new thread with it and shows
    /// that thread expanded. `restore` gets the text back if saving fails.
    pub(in crate::ui) fn add_note(
        self,
        thread: Option<ThreadId>,
        text: String,
        restore: impl FnOnce(String) + 'static,
    ) {
        spawn_forever(async move {
            match api::add_note(thread.clone(), text.clone()).await {
                Ok(added) => {
                    self.finish(Ok(added.inbox));
                    if thread.is_none() {
                        let mut state = self;
                        state.composing.set(false);
                        state.show(Section::Attention);
                        state.open(ThreadId::for_note(&added.note.id));
                    }
                }
                Err(error) => {
                    self.fail(&error);
                    restore(text);
                }
            }
        });
    }
}
