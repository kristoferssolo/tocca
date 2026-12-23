use crate::{
    domain::{
        Context, ContextMark, Mark, Note, NoteId, Placement, PullRequest, ReadMark, ReadState,
        StatusCategory, ThreadId, Ticket, TicketKey, Wait,
    },
    store::Source,
    sync::state::{CachedInputs, context_source},
};
use jiff::Timestamp;
use std::mem;

impl CachedInputs {
    /// Sets the snooze or settle mark of `thread_id`, which replaces its wait
    pub(in crate::sync) fn set_mark(&mut self, thread_id: ThreadId, mark: Mark) {
        self.dirty_threads = true;
        self.forget_wait(&thread_id);
        self.marks.insert(thread_id, mark);
    }

    /// Removes the mark and the wait of `thread_id`
    pub(in crate::sync) fn remove_mark(&mut self, thread_id: &ThreadId) -> bool {
        let had_mark = self.marks.remove(thread_id).is_some();
        let had_wait = self.forget_wait(thread_id);
        let removed = had_mark || had_wait;
        if removed {
            self.dirty_threads = true;
        }
        removed
    }

    /// Sets the wait of `thread_id`, which replaces its snooze or settle mark
    pub(in crate::sync) fn set_wait(&mut self, thread_id: ThreadId, wait: Wait) {
        self.dirty_threads = true;
        self.marks.remove(&thread_id);
        self.forget_wait(&thread_id);
        self.waits.insert(thread_id, wait);
    }

    /// Drops the wait of `thread_id`, held or lapsed, which the caller also
    /// removes from the store; returns whether one held
    fn forget_wait(&mut self, thread_id: &ThreadId) -> bool {
        self.lapsed_waits.retain(|(lapsed, _)| lapsed != thread_id);
        self.waits.remove(thread_id).is_some()
    }

    pub(in crate::sync) const fn has_lapsed_waits(&self) -> bool {
        !self.lapsed_waits.is_empty()
    }

    /// The lapsed waits the store still holds, which the caller deletes
    pub(in crate::sync) fn take_lapsed_waits(&mut self) -> Vec<(ThreadId, Timestamp)> {
        mem::take(&mut self.lapsed_waits)
    }

    /// Returns lapsed waits the store could not delete, for the next try
    pub(in crate::sync) fn restore_lapsed_waits(&mut self, lapsed: Vec<(ThreadId, Timestamp)>) {
        self.lapsed_waits.extend(lapsed);
    }

    pub(in crate::sync) fn set_context_mark(&mut self, context_key: String, mark: ContextMark) {
        self.dirty_threads = true;
        self.context_marks.insert(context_key, mark);
    }

    pub(in crate::sync) fn context_mark(&self, context_key: &str) -> Option<ContextMark> {
        self.context_marks.get(context_key).copied()
    }

    pub(in crate::sync) fn has_context_marks(&self) -> bool {
        !self.context_marks.is_empty()
    }

    pub(in crate::sync) fn remove_context_mark(&mut self, context_key: &str) -> bool {
        let removed = self.context_marks.remove(context_key).is_some();
        if removed {
            self.dirty_threads = true;
        }
        removed
    }

    pub(in crate::sync) const fn reads(&self) -> &ReadState {
        &self.reads
    }

    /// Marks each context in `reads` read through its time, which never
    /// moves a read time back
    pub(in crate::sync) fn mark_read(&mut self, reads: &[(String, Timestamp)]) {
        self.dirty_threads = true;
        for (key, through) in reads {
            if let Some(read) = self.reads.contexts.get_mut(key.as_str()) {
                read.read_at = read.read_at.max(*through);
                read.unread = false;
            } else {
                self.reads.contexts.insert(
                    key.clone(),
                    ReadMark {
                        read_at: *through,
                        unread: false,
                    },
                );
            }
        }
    }

    /// Marks the contexts `keys` unread, keeping when they were last read
    pub(in crate::sync) fn mark_unread(&mut self, keys: &[String]) {
        self.dirty_threads = true;
        let since = self.reads.since;
        for key in keys {
            if let Some(read) = self.reads.contexts.get_mut(key.as_str()) {
                read.unread = true;
            } else {
                self.reads.contexts.insert(
                    key.clone(),
                    ReadMark {
                        read_at: since,
                        unread: true,
                    },
                );
            }
        }
    }

    pub(in crate::sync) fn placement(&self, context_key: &str) -> Option<&Placement> {
        self.placements.get(context_key)
    }

    pub(in crate::sync) fn set_placement(&mut self, context_key: String, placement: Placement) {
        self.dirty_threads = true;
        self.placements.insert(context_key, placement);
    }

    pub(in crate::sync) fn remove_placement(&mut self, context_key: &str) {
        if self.placements.remove(context_key).is_some() {
            self.dirty_threads = true;
        }
    }

    /// The cached Jira tickets with `ticket` in place of the one with its key,
    /// or added after them
    pub(in crate::sync) fn jira_contexts_with(&self, ticket: &Ticket) -> Vec<Context> {
        let mut contexts = self
            .contexts
            .iter()
            .filter(|context| context_source(context) == Some(Source::Jira))
            .cloned()
            .collect::<Vec<_>>();
        upsert_ticket(&mut contexts, ticket.clone());
        contexts
    }

    /// Puts `ticket` in place of the cached ticket with its key, or adds it
    pub(in crate::sync) fn upsert_ticket(&mut self, ticket: Ticket) {
        self.dirty_threads = true;
        upsert_ticket(&mut self.contexts, ticket);
    }

    /// Records that Jira moved `key` to `status`, ahead of the next fetch,
    /// returning whether the ticket is cached
    pub(in crate::sync) fn start_ticket(&mut self, key: &TicketKey, status: &str) -> bool {
        let mut found = false;
        for context in &mut self.contexts {
            if let Context::Ticket(ticket) = context
                && ticket.key == *key
            {
                status.clone_into(&mut ticket.status);
                ticket.category = StatusCategory::InProgress;
                found = true;
            }
        }
        if found {
            self.dirty_threads = true;
        }
        found
    }

    pub(in crate::sync) fn add_note(&mut self, note: Note) {
        self.dirty_threads = true;
        self.contexts.push(Context::Note(note));
    }

    pub(in crate::sync) fn edit_note(&mut self, updated: &Note) -> bool {
        for context in &mut self.contexts {
            if let Context::Note(existing) = context
                && existing.id == updated.id
            {
                existing.text.clone_from(&updated.text);
                self.dirty_threads = true;
                return true;
            }
        }
        false
    }

    pub(in crate::sync) fn delete_note(&mut self, id: &NoteId) -> bool {
        let before = self.contexts.len();
        self.contexts
            .retain(|context| !matches!(context, Context::Note(note) if note.id == *id));
        let deleted = self.contexts.len() < before;
        if deleted {
            self.dirty_threads = true;
        }
        deleted
    }

    pub(in crate::sync) fn record_auto_transition(&mut self, key: TicketKey, merged_at: Timestamp) {
        self.dirty_threads = true;
        self.auto_transitions.insert(key, merged_at);
    }

    /// Return true when an automatic transition for `key` already covers `merged_at`
    pub(in crate::sync) fn auto_transition_attempted(
        &self,
        key: &TicketKey,
        merged_at: Timestamp,
    ) -> bool {
        self.auto_transitions
            .get(key)
            .is_some_and(|&attempted| attempted >= merged_at)
    }

    pub(in crate::sync) fn mark_pr_shared(&mut self, repo: &str, number: u64) {
        if self
            .shared_for_review
            .insert(ThreadId::for_shared_pull_request(repo, number))
        {
            self.dirty_threads = true;
        }
    }

    pub(in crate::sync) fn find_pull_request(
        &self,
        repo: &str,
        number: u64,
    ) -> Option<&PullRequest> {
        self.contexts.iter().find_map(|context| match context {
            Context::PullRequest(pr) if pr.repo == repo && pr.number == number => Some(pr),
            _ => None,
        })
    }
}

fn upsert_ticket(contexts: &mut Vec<Context>, ticket: Ticket) {
    let cached = contexts
        .iter_mut()
        .find(|context| matches!(context, Context::Ticket(cached) if cached.key == ticket.key));
    match cached {
        Some(cached) => *cached = Context::Ticket(ticket),
        None => contexts.push(Context::Ticket(ticket)),
    }
}
