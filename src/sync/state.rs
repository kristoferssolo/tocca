use crate::{
    domain::{
        Context, ContextMark, ContextStatus, Mark, Note, NoteId, Placement, PullRequest, ReadMark,
        ReadState, StatusCategory, Thread, ThreadId, ThreadState, Ticket, TicketKey, Turn, Wait,
    },
    engine::{Input, WorkflowConfig, build_threads, incoming_at, slack_turn},
    store::{Source, Store, SyncState},
    sync::{error::Result, source::PullRequestRef},
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
    mem,
    sync::Arc,
};
use tokio::sync::watch;

/// Immutable snapshot of derived threads and per-source sync status
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxSnapshot {
    /// Monotonically increasing revision number, starting at 0 at startup
    pub revision: u64,
    /// Derived threads sorted newest-first, shared via [`Arc`] so API and UI reads avoid deep clones
    pub threads: Arc<[Arc<Thread>]>,
    /// Persisted sync status for each source that has synced or failed
    pub sync_states: HashMap<Source, SyncState>,
}

/// Cheap subscription handle that yields new [`InboxSnapshot`] revisions
///
/// Backed by [`tokio::sync::watch`], so slow consumers never lag or queue
/// stale snapshots and reads clone only an [`Arc`].
#[derive(Debug)]
pub struct InboxSubscription {
    rx: watch::Receiver<Arc<InboxSnapshot>>,
}

impl InboxSubscription {
    pub(super) const fn new(rx: watch::Receiver<Arc<InboxSnapshot>>) -> Self {
        Self { rx }
    }

    /// Read the latest snapshot without waiting, marking it as seen
    #[must_use]
    pub fn current(&mut self) -> Arc<InboxSnapshot> {
        Arc::clone(&self.rx.borrow_and_update())
    }

    /// Wait until a newer snapshot revision is published and return it
    ///
    /// Returns `None` once the owning [`crate::sync::SyncService`] is dropped.
    pub async fn next_change(&mut self) -> Option<Arc<InboxSnapshot>> {
        self.rx.changed().await.ok()?;
        Some(Arc::clone(&self.rx.borrow_and_update()))
    }

    /// Report whether a newer snapshot is ready to be read
    #[must_use]
    pub fn has_changed(&self) -> bool {
        self.rx.has_changed().unwrap_or(false)
    }

    /// Unwrap the underlying watch receiver for direct use in `tokio::select!`
    #[must_use]
    pub fn into_watch_receiver(self) -> watch::Receiver<Arc<InboxSnapshot>> {
        self.rx
    }
}

#[derive(Debug, Clone)]
pub(super) struct RebuildConfig {
    pub jira_projects: Vec<String>,
    pub workflow: WorkflowConfig,
    pub auto_settle_on_merge: bool,
}

#[derive(Debug)]
pub(super) enum AppliedSourceUpdate {
    Succeeded {
        source: Source,
        /// `None` when fetched contexts are identical to the already-cached ones
        contexts: Option<Vec<Context>>,
        shared_prs: Vec<PullRequestRef>,
        synced_at: Timestamp,
    },
    Failed {
        source: Source,
        error: String,
    },
}

/// In-memory mirror of the store's inputs so rebuilds never re-read SQLite
#[derive(Debug)]
pub(super) struct CachedInputs {
    contexts: Vec<Context>,
    marks: HashMap<ThreadId, Mark>,
    waits: HashMap<ThreadId, Wait>,
    /// Waits a rebuild saw lapse, with when each was set, until the store
    /// forgets them. They leave `waits` at once, so a later return to how
    /// the item was cannot revive them.
    lapsed_waits: Vec<(ThreadId, Timestamp)>,
    context_marks: HashMap<String, ContextMark>,
    shared_for_review: HashSet<ThreadId>,
    auto_transitions: HashMap<TicketKey, Timestamp>,
    placements: HashMap<String, Placement>,
    reads: ReadState,
    sync_states: HashMap<Source, SyncState>,
    dirty_threads: bool,
}

impl CachedInputs {
    /// Load all startup inputs from SQLite on one connection without any network call
    pub(super) async fn load_from_store(store: &Store) -> Result<Self> {
        let loaded = store.load_startup_snapshot().await?;

        let mut contexts =
            Vec::with_capacity(loaded.contexts.len().saturating_add(loaded.notes.len()));
        contexts.extend(loaded.contexts);
        contexts.extend(loaded.notes.into_iter().map(Context::Note));

        let shared_for_review = loaded
            .shared_prs
            .into_keys()
            .map(|(repo, number)| ThreadId::for_pull_request(&repo, number))
            .collect();

        Ok(Self {
            contexts,
            marks: loaded.marks,
            waits: loaded.waits,
            lapsed_waits: Vec::new(),
            context_marks: loaded.context_marks,
            shared_for_review,
            auto_transitions: loaded.auto_transitions,
            placements: loaded.placements,
            reads: loaded.reads,
            sync_states: loaded.sync_states,
            dirty_threads: false,
        })
    }

    /// The tickets the user added by hand, which Jira refreshes read, in key
    /// order so unchanged results compare equal
    pub(super) fn added_ticket_keys(&self) -> Vec<TicketKey> {
        let mut keys = self
            .placements
            .iter()
            .filter(|(_, placement)| placement.added_at.is_some())
            .filter_map(|(key, _)| TicketKey::parse(key.strip_prefix("ticket:")?))
            .collect::<Vec<_>>();
        keys.sort_unstable_by(|a, b| a.as_str().cmp(b.as_str()));
        keys
    }

    /// Derive the current sorted thread list from in-memory inputs
    pub(super) fn build_threads(&self, config: &RebuildConfig, now: Timestamp) -> Vec<Thread> {
        let jira_projects = config
            .jira_projects
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        build_threads(
            &Input {
                contexts: &self.contexts,
                marks: &self.marks,
                waits: &self.waits,
                context_marks: &self.context_marks,
                shared_for_review: &self.shared_for_review,
                jira_projects: &jira_projects,
                workflow: &config.workflow,
                auto_transitions: &self.auto_transitions,
                auto_settle_on_merge: config.auto_settle_on_merge,
                placements: &self.placements,
                reads: &self.reads,
            },
            now,
        )
    }

    /// Build the initial revision-0 snapshot
    pub(super) fn initial_snapshot(
        &mut self,
        config: &RebuildConfig,
        now: Timestamp,
    ) -> Arc<InboxSnapshot> {
        let threads = self.build_threads(config, now);
        self.note_lapsed_waits(&threads);
        Arc::new(InboxSnapshot {
            revision: 0,
            threads: threads.into_iter().map(Arc::new).collect(),
            sync_states: self.sync_states.clone(),
        })
    }

    /// Moves each wait whose item is present in `threads` without it, which
    /// means it no longer holds, from `waits` to `lapsed_waits`. Items that
    /// are not present keep their waits, as their source may be down.
    fn note_lapsed_waits(&mut self, threads: &[Thread]) {
        if self.waits.is_empty() {
            return;
        }
        for thread in threads.iter().filter(|thread| thread.waiting.is_none()) {
            if let Some(wait) = self.waits.remove(&thread.id) {
                self.lapsed_waits.push((thread.id.clone(), wait.at));
            }
        }
    }

    /// Rebuild and publish a new snapshot only if observable state changed
    ///
    /// Unchanged threads reuse their prior [`Arc<Thread>`] so downstream UI
    /// diffs can short-circuit via pointer equality.
    pub(super) fn rebuild_and_publish(
        &mut self,
        config: &RebuildConfig,
        now: Timestamp,
        watch_tx: &watch::Sender<Arc<InboxSnapshot>>,
    ) -> Arc<InboxSnapshot> {
        let previous = Arc::clone(&watch_tx.borrow());
        if !self.dirty_threads && self.snooze_state_unchanged(&previous.threads, now) {
            if previous.sync_states == self.sync_states {
                return previous;
            }
            let next = Arc::new(InboxSnapshot {
                revision: previous.revision.saturating_add(1),
                threads: Arc::clone(&previous.threads),
                sync_states: self.sync_states.clone(),
            });
            watch_tx.send_replace(Arc::clone(&next));
            return next;
        }

        let built = self.build_threads(config, now);
        self.note_lapsed_waits(&built);
        self.dirty_threads = false;
        let mut reused = Vec::with_capacity(built.len());
        let mut prev_by_id: Option<HashMap<&ThreadId, &Arc<Thread>>> = None;
        let mut threads_unchanged = previous.threads.len() == built.len();
        for (index, thread) in built.into_iter().enumerate() {
            if let Some(prev) = previous.threads.get(index)
                && prev.id == thread.id
            {
                if **prev == thread {
                    reused.push(Arc::clone(prev));
                } else {
                    threads_unchanged = false;
                    reused.push(Arc::new(thread));
                }
                continue;
            }
            threads_unchanged = false;
            let map = prev_by_id.get_or_insert_with(|| {
                let mut by_id = HashMap::with_capacity(previous.threads.len());
                for existing in previous.threads.iter() {
                    by_id.insert(&existing.id, existing);
                }
                by_id
            });
            match map.get(&thread.id) {
                Some(existing) if ***existing == thread => reused.push(Arc::clone(existing)),
                _ => reused.push(Arc::new(thread)),
            }
        }
        if previous.sync_states == self.sync_states && threads_unchanged {
            return previous;
        }
        let threads: Arc<[Arc<Thread>]> = if threads_unchanged {
            Arc::clone(&previous.threads)
        } else {
            Arc::from(reused)
        };
        let next = Arc::new(InboxSnapshot {
            revision: previous.revision.saturating_add(1),
            threads,
            sync_states: self.sync_states.clone(),
        });
        watch_tx.send_replace(Arc::clone(&next));
        next
    }

    /// Whether no snooze ended and no wait reminder fell due since
    /// `previous` was built
    fn snooze_state_unchanged(&self, previous: &[Arc<Thread>], now: Timestamp) -> bool {
        let any_snooze = self
            .marks
            .values()
            .any(|mark| matches!(mark, Mark::Snoozed { .. }));
        let any_reminder = self.waits.values().any(|wait| wait.remind_at.is_some());
        if !any_snooze && !any_reminder {
            return true;
        }
        previous.iter().all(|thread| {
            let reminder_due = thread.state == ThreadState::Waiting
                && thread
                    .waiting
                    .and_then(|waiting| waiting.remind_at)
                    .is_some_and(|remind_at| remind_at <= now);
            !reminder_due
                && match (thread.state, self.marks.get(&thread.id)) {
                    (ThreadState::Snoozed { until }, _) => until > now,
                    (_, Some(Mark::Snoozed { until })) => *until <= now,
                    _ => true,
                }
        })
    }

    /// Return true when cached contexts for `source` already equal `incoming`
    pub(super) fn contexts_match(&self, source: Source, incoming: &[Context]) -> bool {
        self.contexts
            .iter()
            .filter(|context| context_source(context) == Some(source))
            .eq(incoming.iter())
    }

    /// Return true when `(repo, number)` is already recorded in `shared_for_review`
    pub(super) fn is_pr_shared(&self, repo: &str, number: u64, key_buf: &mut String) -> bool {
        if self.shared_for_review.is_empty() {
            return false;
        }
        key_buf.clear();
        let _ = write!(key_buf, "pr:{repo}#{number}");
        self.shared_for_review.contains(key_buf.as_str())
    }

    /// Apply a batch of per-source refresh outcomes in one pass without cloning unchanged sources
    pub(super) fn apply_refresh_updates(&mut self, updates: Vec<AppliedSourceUpdate>) {
        let mut replaced_mask: u8 = 0;
        let mut incoming_count: usize = 0;

        for update in &updates {
            if let AppliedSourceUpdate::Succeeded {
                source,
                contexts: Some(contexts),
                ..
            } = update
            {
                replaced_mask |= source_bit(*source);
                incoming_count = incoming_count.saturating_add(contexts.len());
            }
        }

        if replaced_mask != 0 {
            self.dirty_threads = true;
            self.contexts.retain(|context| {
                context_source(context)
                    .is_none_or(|source| (replaced_mask & source_bit(source)) == 0)
            });
            self.contexts.reserve(incoming_count);
        }

        for update in updates {
            match update {
                AppliedSourceUpdate::Succeeded {
                    source,
                    contexts,
                    shared_prs,
                    synced_at,
                } => {
                    if let Some(contexts) = contexts {
                        self.contexts.extend(contexts);
                    }
                    if !shared_prs.is_empty() {
                        self.dirty_threads = true;
                    }
                    for pr in shared_prs {
                        self.shared_for_review.insert(pr.to_thread_id());
                    }
                    self.sync_states.insert(
                        source,
                        SyncState {
                            last_synced_at: Some(synced_at),
                            last_error: None,
                        },
                    );
                }
                AppliedSourceUpdate::Failed { source, error } => {
                    let last_synced_at = self
                        .sync_states
                        .get(&source)
                        .and_then(|state| state.last_synced_at);
                    self.sync_states.insert(
                        source,
                        SyncState {
                            last_synced_at,
                            last_error: Some(error),
                        },
                    );
                }
            }
        }
    }

    /// Sets the snooze or settle mark of `thread_id`, which replaces its wait
    pub(super) fn set_mark(&mut self, thread_id: ThreadId, mark: Mark) {
        self.dirty_threads = true;
        self.forget_wait(&thread_id);
        self.marks.insert(thread_id, mark);
    }

    /// Removes the mark and the wait of `thread_id`
    pub(super) fn remove_mark(&mut self, thread_id: &ThreadId) -> bool {
        let had_mark = self.marks.remove(thread_id).is_some();
        let had_wait = self.forget_wait(thread_id);
        let removed = had_mark || had_wait;
        if removed {
            self.dirty_threads = true;
        }
        removed
    }

    /// Sets the wait of `thread_id`, which replaces its snooze or settle mark
    pub(super) fn set_wait(&mut self, thread_id: ThreadId, wait: Wait) {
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

    pub(super) const fn has_lapsed_waits(&self) -> bool {
        !self.lapsed_waits.is_empty()
    }

    /// The lapsed waits the store still holds, which the caller deletes
    pub(super) fn take_lapsed_waits(&mut self) -> Vec<(ThreadId, Timestamp)> {
        mem::take(&mut self.lapsed_waits)
    }

    /// Returns lapsed waits the store could not delete, for the next try
    pub(super) fn restore_lapsed_waits(&mut self, lapsed: Vec<(ThreadId, Timestamp)>) {
        self.lapsed_waits.extend(lapsed);
    }

    pub(super) fn set_context_mark(&mut self, context_key: String, mark: ContextMark) {
        self.dirty_threads = true;
        self.context_marks.insert(context_key, mark);
    }

    pub(super) fn context_mark(&self, context_key: &str) -> Option<ContextMark> {
        self.context_marks.get(context_key).copied()
    }

    pub(super) fn has_context_marks(&self) -> bool {
        !self.context_marks.is_empty()
    }

    pub(super) const fn reads(&self) -> &ReadState {
        &self.reads
    }

    /// Marks each context in `reads` read through its time, which never
    /// moves a read time back
    pub(super) fn mark_read(&mut self, reads: &[(String, Timestamp)]) {
        self.dirty_threads = true;
        for (key, through) in reads {
            self.reads
                .contexts
                .entry(key.clone())
                .and_modify(|read| {
                    read.read_at = read.read_at.max(*through);
                    read.unread = false;
                })
                .or_insert(ReadMark {
                    read_at: *through,
                    unread: false,
                });
        }
    }

    /// Marks the contexts `keys` unread, keeping when they were last read
    pub(super) fn mark_unread(&mut self, keys: &[String]) {
        self.dirty_threads = true;
        let since = self.reads.since;
        for key in keys {
            self.reads
                .contexts
                .entry(key.clone())
                .and_modify(|read| read.unread = true)
                .or_insert(ReadMark {
                    read_at: since,
                    unread: true,
                });
        }
    }

    pub(super) fn placement(&self, context_key: &str) -> Option<&Placement> {
        self.placements.get(context_key)
    }

    pub(super) fn set_placement(&mut self, context_key: String, placement: Placement) {
        self.dirty_threads = true;
        self.placements.insert(context_key, placement);
    }

    pub(super) fn remove_placement(&mut self, context_key: &str) {
        if self.placements.remove(context_key).is_some() {
            self.dirty_threads = true;
        }
    }

    /// The cached Jira tickets with `ticket` in place of the one with its key,
    /// or added after them
    pub(super) fn jira_contexts_with(&self, ticket: &Ticket) -> Vec<Context> {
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
    pub(super) fn upsert_ticket(&mut self, ticket: Ticket) {
        self.dirty_threads = true;
        upsert_ticket(&mut self.contexts, ticket);
    }

    pub(super) fn remove_context_mark(&mut self, context_key: &str) -> bool {
        let removed = self.context_marks.remove(context_key).is_some();
        if removed {
            self.dirty_threads = true;
        }
        removed
    }

    /// Context keys whose stored mark no longer holds in `threads`. Contexts
    /// that are not present keep their marks, as their source may be down,
    /// except a merged DM row from before each DM message stood alone, which
    /// never comes back once a sync replaced it.
    pub(super) fn lapsed_context_marks(&self, threads: &[Arc<Thread>]) -> Vec<String> {
        if self.context_marks.is_empty() {
            return Vec::new();
        }
        let has_merged_dm_marks = self.context_marks.keys().any(|key| is_merged_dm_key(key));
        let mut present = HashSet::new();
        let mut lapsed = Vec::new();
        let mut key_buf = String::new();
        for context in threads.iter().flat_map(|thread| &thread.contexts) {
            let need_key = context.manual.is_none() || has_merged_dm_marks;
            if !need_key {
                continue;
            }
            context.context.write_key(&mut key_buf);
            if has_merged_dm_marks && is_merged_dm_key(&key_buf) {
                present.insert(key_buf.clone());
            }
            if context.manual.is_none() && self.context_marks.contains_key(key_buf.as_str()) {
                lapsed.push(key_buf.clone());
            }
        }
        if has_merged_dm_marks {
            for key in self.context_marks.keys() {
                if is_merged_dm_key(key) && !present.contains(key.as_str()) {
                    lapsed.push(key.clone());
                }
            }
        }
        lapsed
    }

    /// Done marks that keep what the user already answered in merged DM rows
    /// answered once `incoming` Slack contexts replace them.
    ///
    /// Before each DM message stood alone, a DM's top-level messages were one
    /// row with an empty `thread_ts`, answered by the user's latest message
    /// or settled with its thread. Each message of the same DM that now
    /// stands alone, has no status of its own, and saw nothing after that
    /// answer or settle gets Done, so the split does not bring old asks back.
    /// The marks lapse like any other once someone writes there again.
    pub(super) fn merged_dm_marks(&self, incoming: &[Context]) -> Vec<(String, ContextMark)> {
        let mut carried = Vec::new();
        for context in &self.contexts {
            let Context::Slack(merged) = context else {
                continue;
            };
            if !merged.thread_ts.is_empty() {
                continue;
            }
            let answered = merged
                .messages
                .iter()
                .filter(|message| message.from_me)
                .map(|message| message.at)
                .max();
            let settled = [
                Some(ThreadId::for_slack_thread(&merged.channel_id, "")),
                merged.ticket.as_ref().map(ThreadId::for_ticket),
            ]
            .into_iter()
            .flatten()
            .filter_map(|id| match self.marks.get(&id) {
                Some(Mark::Settled { at }) => Some(*at),
                _ => None,
            })
            .max();
            let Some(cutoff) = answered.max(settled) else {
                continue;
            };
            for split in incoming {
                let Context::Slack(slack) = split else {
                    continue;
                };
                if slack.channel_id != merged.channel_id || slack.thread_ts.is_empty() {
                    continue;
                }
                let auto = slack_turn(slack);
                if auto == Turn::Done || slack.messages.iter().any(|message| message.at > cutoff) {
                    continue;
                }
                let key = split.key();
                if self.context_marks.contains_key(&key)
                    || carried.iter().any(|(known, _)| *known == key)
                {
                    continue;
                }
                let at = incoming_at(split).map_or(cutoff, |incoming| incoming.max(cutoff));
                carried.push((
                    key,
                    ContextMark {
                        status: ContextStatus::Done,
                        auto,
                        at,
                    },
                ));
            }
        }
        carried
    }

    /// The tickets Start would move by the cache that `incoming` Jira
    /// contexts show past to do and still the user's, such as after a move
    /// made in Jira itself.
    /// A ticket the cache lacks, or that is a placeholder on either side,
    /// has no known move.
    pub(super) fn tickets_left_to_do(&self, incoming: &[Context]) -> Vec<TicketKey> {
        let to_do = self
            .contexts
            .iter()
            .filter_map(|context| match context {
                Context::Ticket(ticket)
                    if ticket.moves_on_start() && ticket.unavailable.is_none() =>
                {
                    Some(&ticket.key)
                }
                _ => None,
            })
            .collect::<HashSet<_>>();
        if to_do.is_empty() {
            return Vec::new();
        }
        incoming
            .iter()
            .filter_map(|context| match context {
                Context::Ticket(ticket)
                    if ticket.category != StatusCategory::ToDo
                        && !ticket.not_mine
                        && ticket.unavailable.is_none()
                        && to_do.contains(&ticket.key) =>
                {
                    Some(ticket.key.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// Records that Jira moved `key` to `status`, ahead of the next fetch,
    /// returning whether the ticket is cached
    pub(super) fn start_ticket(&mut self, key: &TicketKey, status: &str) -> bool {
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

    pub(super) fn add_note(&mut self, note: Note) {
        self.dirty_threads = true;
        self.contexts.push(Context::Note(note));
    }

    pub(super) fn edit_note(&mut self, updated: &Note) -> bool {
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

    pub(super) fn delete_note(&mut self, id: &NoteId) -> bool {
        let before = self.contexts.len();
        self.contexts
            .retain(|context| !matches!(context, Context::Note(note) if note.id == *id));
        let deleted = self.contexts.len() < before;
        if deleted {
            self.dirty_threads = true;
        }
        deleted
    }

    pub(super) fn record_auto_transition(&mut self, key: TicketKey, merged_at: Timestamp) {
        self.dirty_threads = true;
        self.auto_transitions.insert(key, merged_at);
    }

    /// Return true when an automatic transition for `key` already covers `merged_at`
    pub(super) fn auto_transition_attempted(&self, key: &TicketKey, merged_at: Timestamp) -> bool {
        self.auto_transitions
            .get(key)
            .is_some_and(|&attempted| attempted >= merged_at)
    }

    pub(super) fn mark_pr_shared(&mut self, repo: &str, number: u64) {
        if self
            .shared_for_review
            .insert(ThreadId::for_pull_request(repo, number))
        {
            self.dirty_threads = true;
        }
    }

    pub(super) fn find_pull_request(&self, repo: &str, number: u64) -> Option<&PullRequest> {
        self.contexts.iter().find_map(|context| match context {
            Context::PullRequest(pr) if pr.repo == repo && pr.number == number => Some(pr),
            _ => None,
        })
    }
}

const fn source_bit(source: Source) -> u8 {
    match source {
        Source::Jira => 1,
        Source::GitHub => 2,
        Source::Slack => 4,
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

const fn context_source(context: &Context) -> Option<Source> {
    match context {
        Context::Ticket(_) => Some(Source::Jira),
        Context::PullRequest(_) => Some(Source::GitHub),
        Context::Slack(_) => Some(Source::Slack),
        Context::Note(_) => None,
    }
}

/// Whether `key` is the [`Context::key`] of a merged DM row: a Slack
/// conversation without a `thread_ts`.
fn is_merged_dm_key(key: &str) -> bool {
    key.strip_prefix("slack:")
        .is_some_and(|rest| rest.ends_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{
            ChannelKind, Checks, Discussion, Message, Person, PrRole, PrState, Relations,
            ReviewDecision, SlackThread, Staging, StatusCategory, Ticket, TicketKey,
        },
        engine::wait_signals,
    };
    use claims::assert_ok;
    use std::{
        hint::black_box,
        time::{Duration, Instant},
    };

    fn bench_ticket(idx: u32, at: Timestamp) -> Context {
        Context::Ticket(Ticket {
            key: TicketKey::parse(&format!("OPS-{idx}")).expect("valid ticket key"),
            summary: format!("Harden background sync retry queue and metrics batch #{idx}"),
            status: "In Progress".to_owned(),
            category: StatusCategory::InProgress,
            url: format!("https://jira.example.test/browse/OPS-{idx}"),
            updated_at: at,
            discussion: Discussion::default(),
            relations: Relations::default(),
            not_mine: false,
            unavailable: None,
        })
    }

    fn bench_pr(repo: &str, idx: u64, at: Timestamp) -> Context {
        let unanswered = (1_u32..=2)
            .map(|comment| Message {
                author: Person {
                    id: format!("rev-{comment}"),
                    name: format!("Reviewer {comment}"),
                },
                from_me: false,
                text: format!(
                    "Should we cap retries when the upstream returns 429 on attempt {comment}?"
                ),
                at,
                url: Some(format!(
                    "https://github.example.test/{repo}/pull/{idx}#r{comment}"
                )),
                mentions_me: false,
            })
            .collect();
        Context::PullRequest(PullRequest {
            repo: repo.to_owned(),
            number: idx,
            title: format!("OPS-{idx}: Tighten idempotency checks for webhook ingest"),
            url: format!("https://github.example.test/{repo}/pull/{idx}"),
            description: String::new(),
            author: Person {
                id: format!("dev-{idx}"),
                name: format!("Developer {idx}"),
            },
            role: if idx.is_multiple_of(2) {
                PrRole::Author
            } else {
                PrRole::Reviewer { requested: true }
            },
            state: PrState::Open,
            checks: Checks::Passing,
            review: ReviewDecision::Pending,
            unanswered,
            reviewed_at: None,
            ticket: TicketKey::parse(&format!("OPS-{idx}")),
            updated_at: at,
            merged_at: None,
            head_branch: String::new(),
            base_branch: String::new(),
            staging: Staging::Untracked,
        })
    }

    fn bench_slack(idx: u32, at: Timestamp) -> Context {
        let messages = (1_u32..=3)
            .map(|msg| Message {
                author: Person {
                    id: format!("U{msg:04}"),
                    name: format!("Teammate {msg}"),
                },
                from_me: msg == 2,
                text: format!(
                    "Checking on rollout status for OPS-{idx} message {msg}, logs look steady."
                ),
                at,
                url: None,
                mentions_me: false,
            })
            .collect();
        Context::Slack(SlackThread {
            skipped: 0,
            channel_id: format!("C01OPS{idx:03}"),
            channel_name: "backend-ops".to_owned(),
            kind: ChannelKind::Channel,
            thread_ts: format!("171257{idx:04}.000100"),
            permalink: format!(
                "https://slack.example.test/archives/C01OPS{idx:03}/p171257{idx:04}000100"
            ),
            messages,
            ticket: TicketKey::parse(&format!("OPS-{idx}")),
        })
    }

    fn print_bench_stats(label: &str, mut samples: Vec<Duration>) {
        samples.sort_unstable();
        let count = u32::try_from(samples.len()).expect("sample count fits u32");
        let total_ms: f64 = samples.iter().map(|d| d.as_secs_f64() * 1000.0).sum();
        let min_ms = samples[0].as_secs_f64() * 1000.0;
        let p50_ms = samples[samples.len() / 2].as_secs_f64() * 1000.0;
        let p95_ms = samples[samples.len().saturating_mul(95) / 100].as_secs_f64() * 1000.0;
        let mean_ms = total_ms / f64::from(count);
        println!("{label}: min={min_ms:.3} p50={p50_ms:.3} p95={p95_ms:.3} mean={mean_ms:.3}");
    }

    #[test]
    #[ignore = "manual performance benchmark"]
    fn benchmark_rebuild_500_contexts() {
        const WARMUP: u32 = 10;
        const ITERATIONS: u32 = 200;

        let base_ts: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
        let mut contexts = Vec::with_capacity(500);
        contexts.extend((1_u32..=150).map(|i| bench_ticket(i, base_ts)));
        contexts.extend((1_u64..=150).map(|i| bench_pr("acme/backend-service", i, base_ts)));
        contexts.extend((1_u32..=200).map(|i| bench_slack(i, base_ts)));
        assert_eq!(contexts.len(), 500);

        let mut inputs = CachedInputs {
            contexts,
            marks: HashMap::new(),
            waits: HashMap::new(),
            lapsed_waits: Vec::new(),
            context_marks: HashMap::new(),
            shared_for_review: HashSet::new(),
            auto_transitions: HashMap::new(),
            placements: HashMap::new(),
            reads: ReadState::default(),
            sync_states: HashMap::new(),
            dirty_threads: false,
        };
        let config = RebuildConfig {
            jira_projects: vec!["OPS".to_owned()],
            workflow: WorkflowConfig::default(),
            auto_settle_on_merge: true,
        };

        for _ in 0..WARMUP {
            let threads = inputs.build_threads(&config, base_ts);
            assert_eq!(threads.len(), 200);
        }

        let (watch_tx, _watch_rx) = watch::channel(inputs.initial_snapshot(&config, base_ts));
        let cap = usize::try_from(ITERATIONS).expect("fits usize");
        let mut rebuild_only = Vec::with_capacity(cap);
        let mut rebuild_and_publish = Vec::with_capacity(cap);

        for idx in 1..=ITERATIONS {
            let now = assert_ok!(Timestamp::from_second(
                base_ts.as_second().saturating_add(i64::from(idx))
            ));
            let start = Instant::now();
            let threads = inputs.build_threads(&config, now);
            rebuild_only.push(start.elapsed());
            assert_eq!(threads.len(), 200);

            inputs.sync_states.insert(
                Source::Jira,
                SyncState {
                    last_synced_at: Some(now),
                    last_error: None,
                },
            );
            let start = Instant::now();
            let snapshot = inputs.rebuild_and_publish(&config, now, &watch_tx);
            rebuild_and_publish.push(start.elapsed());
            assert_eq!(snapshot.revision, u64::from(idx));
            assert_eq!(snapshot.threads.len(), 200);
        }

        let read_start = Instant::now();
        for _ in 0_u32..10_000 {
            let snap = Arc::clone(&watch_tx.borrow());
            black_box(snap.revision);
        }
        let read_ns = read_start.elapsed().as_secs_f64() * 1e9 / 10_000.0;

        println!("BENCHMARK_SYNC_REBUILD_500_CONTEXTS contexts=500 threads=200");
        print_bench_stats("rebuild_only_ms", rebuild_only);
        print_bench_stats("rebuild_and_publish_ms", rebuild_and_publish);
        println!("snapshot_arc_read_ns: mean={read_ns:.1}");
    }

    #[test]
    fn a_lapsed_wait_stays_lapsed_when_the_item_changes_back_before_pruning() {
        let now: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
        let draft = |checks| {
            let mut context = bench_pr("acme/api", 2, now);
            if let Context::PullRequest(pr) = &mut context {
                pr.state = PrState::Draft;
                pr.unanswered.clear();
                pr.checks = checks;
            }
            context
        };
        let mut inputs = CachedInputs {
            contexts: vec![draft(Checks::Passing)],
            marks: HashMap::new(),
            waits: HashMap::new(),
            lapsed_waits: Vec::new(),
            context_marks: HashMap::new(),
            shared_for_review: HashSet::new(),
            auto_transitions: HashMap::new(),
            placements: HashMap::new(),
            reads: ReadState::default(),
            sync_states: HashMap::new(),
            dirty_threads: false,
        };
        let config = RebuildConfig {
            jira_projects: vec!["OPS".to_owned()],
            workflow: WorkflowConfig::default(),
            auto_settle_on_merge: true,
        };
        let (watch_tx, _rx) = watch::channel(inputs.initial_snapshot(&config, now));
        let thread = Arc::clone(&watch_tx.borrow().threads[0]);
        let wait = Wait {
            at: now,
            remind_at: None,
            baseline: wait_signals(&thread.contexts, &thread.actions),
        };
        inputs.set_wait(thread.id.clone(), wait);
        let waiting = inputs.rebuild_and_publish(&config, now, &watch_tx);
        assert_eq!(waiting.threads[0].state, ThreadState::Waiting);

        let mut fetched = |checks| {
            inputs.apply_refresh_updates(vec![AppliedSourceUpdate::Succeeded {
                source: Source::GitHub,
                contexts: Some(vec![draft(checks)]),
                shared_prs: Vec::new(),
                synced_at: now,
            }]);
            let snapshot = inputs.rebuild_and_publish(&config, now, &watch_tx);
            snapshot.threads[0].waiting
        };
        assert_eq!(fetched(Checks::Failing), None);
        assert_eq!(
            fetched(Checks::Passing),
            None,
            "the wait does not come back"
        );
        assert_eq!(inputs.take_lapsed_waits(), vec![(thread.id.clone(), now)]);
    }

    #[test]
    fn rebuild_reuses_arc_pointers_for_unchanged_threads() {
        let now: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
        let mut inputs = CachedInputs {
            contexts: vec![bench_ticket(1, now), bench_ticket(2, now)],
            marks: HashMap::new(),
            waits: HashMap::new(),
            lapsed_waits: Vec::new(),
            context_marks: HashMap::new(),
            shared_for_review: HashSet::new(),
            auto_transitions: HashMap::new(),
            placements: HashMap::new(),
            reads: ReadState::default(),
            sync_states: HashMap::new(),
            dirty_threads: false,
        };
        let config = RebuildConfig {
            jira_projects: vec!["OPS".to_owned()],
            workflow: WorkflowConfig::default(),
            auto_settle_on_merge: true,
        };
        let initial = inputs.initial_snapshot(&config, now);
        let (watch_tx, _rx) = watch::channel(Arc::clone(&initial));

        // Updating only sync_states reuses the entire Arc<[Arc<Thread>]> slice.
        inputs.sync_states.insert(
            Source::Jira,
            SyncState {
                last_synced_at: Some(now),
                last_error: None,
            },
        );
        let after_sync_state = inputs.rebuild_and_publish(&config, now, &watch_tx);
        assert_eq!(after_sync_state.revision, 1);
        assert!(Arc::ptr_eq(&initial.threads, &after_sync_state.threads));

        // Snoozing thread 1 replaces thread 1's Arc while keeping thread 2's Arc identical.
        let id_1 = ThreadId::for_ticket(&TicketKey::parse("OPS-1").expect("valid key"));
        let id_2 = ThreadId::for_ticket(&TicketKey::parse("OPS-2").expect("valid key"));
        let until: Timestamp = assert_ok!("2026-12-12T09:00:00Z".parse());
        inputs.set_mark(id_1.clone(), Mark::Snoozed { until });
        let after_mark = inputs.rebuild_and_publish(&config, now, &watch_tx);
        assert_eq!(after_mark.revision, 2);

        let before_1 = initial.threads.iter().find(|t| t.id == id_1).expect("t1");
        let before_2 = initial.threads.iter().find(|t| t.id == id_2).expect("t2");
        let after_1 = after_mark
            .threads
            .iter()
            .find(|t| t.id == id_1)
            .expect("t1");
        let after_2 = after_mark
            .threads
            .iter()
            .find(|t| t.id == id_2)
            .expect("t2");
        assert!(!Arc::ptr_eq(before_1, after_1));
        assert!(Arc::ptr_eq(before_2, after_2));
    }
}
