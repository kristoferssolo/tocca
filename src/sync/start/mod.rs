//! Statuses the user sets on single contexts, and Start, which takes up a
//! work item's asks. A ticket the user moves past to do in Jira itself takes
//! up its work item's asks the same way, and one moved back to to do hands
//! them back.

mod moves;
#[cfg(test)]
mod tests;

pub(super) use crate::sync::start::moves::{FetchedMoves, TicketMoves};
use crate::{
    domain::{
        Context, ContextMark, ContextStatus, Thread, ThreadContext, ThreadId, TicketKey, Turn,
    },
    engine::{asks, incoming_at},
    store::Source,
    sync::{
        SyncService,
        error::{Result, SourceError, SyncError},
        start::moves::{SeenMove, returned_at, tickets_to_start},
        state::InboxSnapshot,
    },
};
use jiff::Timestamp;
use std::{
    collections::HashMap,
    sync::{Arc, MutexGuard, PoisonError},
};
use tokio::time;

impl SyncService {
    /// Sets the status of the context with `context_key` by hand, or with
    /// `None` hands it back to the derived turn, then rebuilds and notifies
    ///
    /// # Errors
    ///
    /// [`SyncError::UnknownContext`] when no current thread has the context,
    /// or [`SyncError::Store`] when the status cannot be saved.
    pub async fn set_context_status(
        &self,
        context_key: &str,
        status: Option<ContextStatus>,
    ) -> Result<Arc<InboxSnapshot>> {
        let _mutation = self.inner.mutation_lock.lock().await;
        let current = self.snapshot();
        let Some(context) = current
            .threads
            .iter()
            .flat_map(|thread| &thread.contexts)
            .find(|context| context.context.has_key(context_key))
        else {
            return Err(SyncError::UnknownContext(context_key.to_owned()));
        };
        let Some(status) = status else {
            if !self.inner.store.clear_context_mark(context_key).await? {
                return Ok(current);
            }
            return Ok(self.inner.mutate_and_rebuild(|inputs| {
                inputs.remove_context_mark(context_key);
            }));
        };
        let auto = if context.manual.is_some() {
            self.stored_auto(context_key).unwrap_or(context.turn)
        } else {
            context.turn
        };
        let mark = self.mark_now(&context.context, status, auto);
        self.inner.store.set_context_mark(context_key, mark).await?;
        Ok(self.inner.mutate_and_rebuild(|inputs| {
            inputs.set_context_mark(context_key.to_owned(), mark);
        }))
    }

    /// Takes up `thread`: moves each of its tickets that is still to do to
    /// the start status in Jira, then marks every context that still asks
    /// something as needing the user's reply
    ///
    /// A failed transition changes nothing here and is returned, so the user
    /// can try again. Starts run one at a time, and a ticket that already
    /// left to do is not moved twice.
    ///
    /// # Errors
    ///
    /// [`SyncError::UnknownThread`] when the thread is gone,
    /// [`SyncError::SourceNotConfigured`] when a ticket needs moving without
    /// a Jira transitioner, [`SyncError::ActionFailed`] when Jira rejects
    /// the move or times out, or [`SyncError::Store`] when a status cannot be
    /// saved.
    pub async fn start(&self, thread_id: &ThreadId) -> Result<Arc<InboxSnapshot>> {
        let _transitions = self.inner.automatic_lock.lock().await;
        let thread = self.current_thread(thread_id)?;
        let to_start = tickets_to_start(&thread);
        if !to_start.is_empty() {
            let to_status = self.inner.rebuild_config.workflow.start_status.clone();
            for key in &to_start {
                self.transition(key, &to_status).await?;
                self.inner.mutate_and_rebuild(|inputs| {
                    inputs.start_ticket(key, &to_status);
                });
            }
        }
        {
            let _mutation = self.inner.mutation_lock.lock().await;
            let thread = self.current_thread(thread_id)?;
            let marks = self.take_up_marks(&thread.contexts);
            self.save_take_up(marks).await?;
        }
        if !to_start.is_empty() && self.inner.sources.contains_key(&Source::Jira) {
            // The move already succeeded; a failed fetch shows in the sync status
            self.inner.refresh_selected(&[Source::Jira]).await?;
        }
        Ok(self.snapshot())
    }

    /// Takes up the asks of each work item with a ticket of the user's that a
    /// refresh saw leave to do, as [`Self::start`] does after its move, and
    /// hands back those of an item whose ticket it saw return to to do.
    /// Returns the snapshot when any changed.
    ///
    /// Only asks that had arrived when the refresh saw the move are taken
    /// up, so one that came later still asks. A failed save keeps the moves
    /// for the next refresh.
    pub(super) async fn follow_ticket_moves(&self) -> Result<Option<Arc<InboxSnapshot>>> {
        if !self
            .inner
            .ticket_moves
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .has_seen()
        {
            return Ok(None);
        }
        let _transitions = self.inner.automatic_lock.lock().await;
        let _mutation = self.inner.mutation_lock.lock().await;
        let seen = self
            .inner
            .ticket_moves
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_seen();
        let current = self.snapshot();
        let asks = current.threads.iter().flat_map(|thread| {
            let seen_at = thread
                .contexts
                .iter()
                .filter_map(|context| match &context.context {
                    Context::Ticket(ticket) => match seen.get(&ticket.key) {
                        Some(SeenMove::Left(at)) => Some(*at),
                        _ => None,
                    },
                    _ => None,
                })
                .max();
            thread.contexts.iter().filter(move |context| {
                seen_at.is_some_and(|seen_at| context.ask.is_some_and(|ask| ask <= seen_at))
            })
        });
        let marks = self.take_up_marks(asks);
        let handed_back = self.taken_up_before_return(&current.threads, &seen);
        let followed = self.save_followed_moves(marks, &handed_back).await;
        if followed.is_err() {
            self.inner
                .ticket_moves
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .restore(seen);
        }
        followed
    }

    /// Keys of the contexts in `threads` whose asks were taken up before a
    /// ticket of their work item was seen back in to do. An item with another
    /// ticket in progress is still taken up.
    fn taken_up_before_return(
        &self,
        threads: &[Arc<Thread>],
        seen: &HashMap<TicketKey, SeenMove>,
    ) -> Vec<String> {
        if !seen
            .values()
            .any(|seen_move| matches!(seen_move, SeenMove::Returned(_)))
        {
            return Vec::new();
        }
        let state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !state.has_context_marks() {
            return Vec::new();
        }
        let mut handed_back = Vec::new();
        let mut key_buf = String::new();
        for thread in threads {
            let Some(returned_at) = returned_at(thread, seen) else {
                continue;
            };
            for context in &thread.contexts {
                context.context.write_key(&mut key_buf);
                let Some(mark) = state.context_mark(key_buf.as_str()) else {
                    continue;
                };
                if mark.status == ContextStatus::NeedsReply
                    && mark.at <= returned_at
                    && asks(&context.context, mark.auto)
                {
                    handed_back.push(key_buf.clone());
                }
            }
        }
        drop(state);
        handed_back
    }

    /// Saves and applies take-up `marks` and forgets those of `handed_back`,
    /// returning the snapshot when there were any. Callers hold
    /// `mutation_lock`.
    async fn save_followed_moves(
        &self,
        marks: Vec<(String, ContextMark)>,
        handed_back: &[String],
    ) -> Result<Option<Arc<InboxSnapshot>>> {
        let taken_up = self.save_take_up(marks).await?;
        if handed_back.is_empty() {
            return Ok(taken_up);
        }
        self.inner.store.clear_context_marks(handed_back).await?;
        Ok(Some(self.inner.mutate_and_rebuild(|inputs| {
            for key in handed_back {
                inputs.remove_context_mark(key);
            }
        })))
    }

    /// Marks that take up each of `contexts` that still asks something, as
    /// needing the user's reply
    fn take_up_marks<'a>(
        &self,
        contexts: impl IntoIterator<Item = &'a ThreadContext>,
    ) -> Vec<(String, ContextMark)> {
        contexts
            .into_iter()
            .filter(|context| context.ask.is_some())
            .map(|context| {
                let mark = self.mark_now(&context.context, ContextStatus::NeedsReply, context.turn);
                (context.context.key(), mark)
            })
            .collect()
    }

    /// Saves and applies take-up `marks`, returning the snapshot when there
    /// were any. Callers hold `mutation_lock`.
    async fn save_take_up(
        &self,
        marks: Vec<(String, ContextMark)>,
    ) -> Result<Option<Arc<InboxSnapshot>>> {
        if marks.is_empty() {
            return Ok(None);
        }
        self.inner.store.set_context_marks(&marks).await?;
        Ok(Some(self.inner.mutate_and_rebuild(|inputs| {
            for (key, mark) in marks {
                inputs.set_context_mark(key, mark);
            }
        })))
    }

    /// Forgets context statuses that no longer hold, so a later return to the
    /// turn they were set over does not revive them. Returns the snapshot
    /// when any were forgotten.
    pub(super) async fn prune_context_marks(&self) -> Result<Option<Arc<InboxSnapshot>>> {
        if !self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .has_context_marks()
        {
            return Ok(None);
        }
        let _mutation = self.inner.mutation_lock.lock().await;
        let current = self.snapshot();
        let lapsed = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .lapsed_context_marks(&current.threads);
        if lapsed.is_empty() {
            return Ok(None);
        }
        self.inner.store.clear_context_marks(&lapsed).await?;
        Ok(Some(self.inner.mutate_and_rebuild(|inputs| {
            for key in &lapsed {
                inputs.remove_context_mark(key);
            }
        })))
    }

    fn current_thread(&self, thread_id: &ThreadId) -> Result<Arc<Thread>> {
        self.snapshot()
            .threads
            .iter()
            .find(|thread| thread.id == *thread_id)
            .cloned()
            .ok_or_else(|| SyncError::UnknownThread(thread_id.clone()))
    }

    fn stored_auto(&self, context_key: &str) -> Option<Turn> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .context_mark(context_key)
            .map(|mark| mark.auto)
    }

    /// A mark set now. It dates from the latest message in the context when
    /// that is later, so clock skew does not end it at once.
    fn mark_now(&self, context: &Context, status: ContextStatus, auto: Turn) -> ContextMark {
        let now: Timestamp = (self.inner.clock)();
        ContextMark {
            status,
            auto,
            at: incoming_at(context).map_or(now, |incoming| incoming.max(now)),
        }
    }

    /// Moves `key` to `to_status` in Jira. The move counts as Tocca's own,
    /// so the refresh that sees it takes up nothing.
    pub(super) async fn transition(&self, key: &TicketKey, to_status: &str) -> Result<()> {
        let transitioner = self
            .inner
            .ticket_transitioner
            .as_ref()
            .map(Arc::clone)
            .ok_or(SyncError::SourceNotConfigured(Source::Jira))?;
        let timeout = self.inner.source_timeout;
        // Recorded first, as a poll may fetch the moved ticket before it returns
        self.ticket_moves().begin(key.clone());
        let error =
            match time::timeout(timeout, transitioner.transition_ticket(key, to_status)).await {
                Ok(Ok(())) => {
                    let finished_at = (self.inner.clock)();
                    self.ticket_moves().finish(key, finished_at);
                    return Ok(());
                }
                Ok(Err(error)) => error,
                Err(_) => SourceError::timeout(Source::Jira, timeout),
            };
        self.ticket_moves().abandon(key);
        Err(SyncError::ActionFailed {
            source: Source::Jira,
            error,
        })
    }

    fn ticket_moves(&self) -> MutexGuard<'_, TicketMoves> {
        self.inner
            .ticket_moves
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}
