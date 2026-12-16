use crate::{
    domain::{Mark, Note, NoteId, ThreadId, Wait},
    engine::{latest_activity, wait_signals},
    sync::{
        SyncService,
        error::{Result, SyncError},
        state::InboxSnapshot,
    },
};
use jiff::Timestamp;
use std::sync::{Arc, PoisonError};

impl SyncService {
    /// Snooze `thread_id` until `until`, persist the mark, rebuild, and notify
    ///
    /// # Errors
    ///
    /// Returns [`crate::sync::SyncError::Store`] if writing the mark to
    /// `SQLite` fails.
    pub async fn snooze(
        &self,
        thread_id: &ThreadId,
        until: Timestamp,
    ) -> Result<Arc<InboxSnapshot>> {
        let _mutation = self.inner.mutation_lock.lock().await;
        let mark = Mark::Snoozed { until };
        self.inner.store.set_mark(thread_id, mark).await?;
        let snapshot = self.inner.mutate_and_rebuild(|inputs| {
            inputs.set_mark(thread_id.clone(), mark);
        });
        Ok(snapshot)
    }

    /// Settle `thread_id`, persist the mark, rebuild, and notify
    ///
    /// Uses `max(now, thread.updated_at)` as the settle timestamp so minor
    /// clock skew on upstream timestamps never reopens the thread immediately.
    ///
    /// # Errors
    ///
    /// Returns [`crate::sync::SyncError::Store`] if writing the mark to
    /// `SQLite` fails.
    pub async fn settle(&self, thread_id: &ThreadId) -> Result<Arc<InboxSnapshot>> {
        let _mutation = self.inner.mutation_lock.lock().await;
        let now = (self.inner.clock)();
        let current = self.snapshot();
        let thread_updated_at = current
            .threads
            .iter()
            .find(|thread| thread.id == *thread_id)
            .map(|thread| thread.updated_at);
        let settled_at = thread_updated_at.map_or(now, |updated| now.max(updated));
        let mark = Mark::Settled { at: settled_at };

        self.inner.store.set_mark(thread_id, mark).await?;
        let snapshot = self.inner.mutate_and_rebuild(|inputs| {
            inputs.set_mark(thread_id.clone(), mark);
        });
        Ok(snapshot)
    }

    /// Puts `thread_id` in Waiting by hand, to come back to the inbox at
    /// `remind_at` unless someone responds first, then rebuilds and notifies.
    /// It replaces the item's snooze or settle mark, or an earlier wait.
    ///
    /// The wait dates from now, or from the latest activity in the item when
    /// that is later, so clock skew does not end it at once. What asks the
    /// user now does not end it; see [`wait_signals`].
    ///
    /// # Errors
    ///
    /// [`SyncError::UnknownThread`] when no current thread has `thread_id`,
    /// or [`SyncError::Store`] when the wait cannot be saved.
    pub async fn wait(
        &self,
        thread_id: &ThreadId,
        remind_at: Option<Timestamp>,
    ) -> Result<Arc<InboxSnapshot>> {
        let _mutation = self.inner.mutation_lock.lock().await;
        let now = (self.inner.clock)();
        let current = self.snapshot();
        let Some(thread) = current
            .threads
            .iter()
            .find(|thread| thread.id == *thread_id)
        else {
            return Err(SyncError::UnknownThread(thread_id.clone()));
        };
        let latest = thread.contexts.iter().filter_map(latest_activity).max();
        let wait = Wait {
            at: latest.map_or(now, |latest| latest.max(now)),
            remind_at,
            baseline: wait_signals(&thread.contexts, &thread.actions),
        };
        self.inner.store.set_wait(thread_id, &wait).await?;
        Ok(self.inner.mutate_and_rebuild(|inputs| {
            inputs.set_wait(thread_id.clone(), wait);
        }))
    }

    /// Deletes from the store the waits a rebuild saw lapse, so a restart
    /// does not revive them or their reminders. The rebuild already dropped
    /// them in memory, so nothing changes on screen.
    pub(super) async fn prune_waits(&self) -> Result<()> {
        let state = || {
            self.inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        if !state().has_lapsed_waits() {
            return Ok(());
        }
        // Waiting, snoozing, or resuming the same item under this lock
        // replaces the lapsed wait first, so its deletion never meets a newer one.
        let _mutation = self.inner.mutation_lock.lock().await;
        let lapsed = state().take_lapsed_waits();
        if let Err(error) = self.inner.store.clear_lapsed_waits(&lapsed).await {
            state().restore_lapsed_waits(lapsed);
            return Err(error.into());
        }
        Ok(())
    }

    /// Unsnooze, reopen, or stop waiting on `thread_id` by clearing its
    /// manual [`Mark`] or wait
    ///
    /// If the thread had no manual mark, returns the current snapshot without
    /// rebuilding or emitting a change notification.
    ///
    /// # Errors
    ///
    /// Returns [`crate::sync::SyncError::Store`] if deleting the mark from
    /// `SQLite` fails.
    pub async fn clear_mark(&self, thread_id: &ThreadId) -> Result<Arc<InboxSnapshot>> {
        let _mutation = self.inner.mutation_lock.lock().await;
        let removed = self.inner.store.clear_mark(thread_id).await?;
        if !removed {
            return Ok(self.snapshot());
        }
        let snapshot = self.inner.mutate_and_rebuild(|inputs| {
            inputs.remove_mark(thread_id);
        });
        Ok(snapshot)
    }

    /// Create a note (standalone or attached to `thread`), rebuild, and notify
    ///
    /// # Errors
    ///
    /// Returns [`crate::sync::SyncError::Store`] if inserting the note into
    /// `SQLite` fails.
    pub async fn add_note(&self, thread: Option<&ThreadId>, text: &str) -> Result<Note> {
        let _mutation = self.inner.mutation_lock.lock().await;
        let created_at = (self.inner.clock)();
        let note = self
            .inner
            .store
            .create_note(thread, text, created_at)
            .await?;
        self.inner.mutate_and_rebuild(|inputs| {
            inputs.add_note(note.clone());
        });
        Ok(note)
    }

    /// Update an existing note's text, rebuild, and notify
    ///
    /// Returns `Ok(None)` without rebuilding or notifying if no note has `id`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::sync::SyncError::Store`] if updating the note in
    /// `SQLite` fails.
    pub async fn edit_note(&self, id: &NoteId, text: &str) -> Result<Option<Note>> {
        let _mutation = self.inner.mutation_lock.lock().await;
        let Some(updated) = self.inner.store.edit_note(id, text).await? else {
            return Ok(None);
        };
        self.inner.mutate_and_rebuild(|inputs| {
            inputs.edit_note(&updated);
        });
        Ok(Some(updated))
    }

    /// Delete a note by [`NoteId`], rebuild, and notify
    ///
    /// Returns `Ok(false)` without rebuilding or notifying if no note had `id`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::sync::SyncError::Store`] if deleting the note from
    /// `SQLite` fails.
    pub async fn delete_note(&self, id: &NoteId) -> Result<bool> {
        let _mutation = self.inner.mutation_lock.lock().await;
        let deleted = self.inner.store.delete_note(id).await?;
        if !deleted {
            return Ok(false);
        }
        self.inner.mutate_and_rebuild(|inputs| {
            inputs.delete_note(id);
        });
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{
            ChannelKind, Context, ContextStatus, Message, SlackThread, StatusCategory, ThreadState,
            TicketKey, Waiting,
        },
        fixtures::builders,
        store::{Source, Store},
        sync::{ContextSource, SourceError, SourceFetch},
    };
    use claims::{assert_none, assert_ok, assert_ok_eq, assert_some};
    use rstest::rstest;
    use std::{
        collections::HashMap,
        future::ready,
        sync::{Arc, Mutex},
    };
    use tempfile::{TempDir, tempdir};

    fn ts(raw: &str) -> Timestamp {
        assert_ok!(raw.parse())
    }

    fn ticket(key: &str, at: Timestamp) -> Context {
        let key = TicketKey::parse(key).expect("valid key");
        builders::ticket(
            &key,
            "Ship feature",
            ("In Progress", StatusCategory::InProgress),
            at,
        )
    }

    #[tokio::test]
    async fn marks_and_notes_update_store_rebuild_and_notify_once_each() {
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let now = ts("2026-12-11T10:00:00Z");
        let until = ts("2026-12-11T14:00:00Z");
        let thread_id = ThreadId::for_ticket(&assert_some!(TicketKey::parse("OPS-1")));

        assert_ok!(
            store
                .save_sync_snapshot(Source::Jira, &[ticket("OPS-1", now)], now)
                .await
        );

        let service = assert_ok!(
            SyncService::builder(store.clone())
                .with_clock(move || now)
                .build()
                .await
        );
        let mut sub = service.subscribe();
        assert_eq!(sub.current().revision, 0);

        let snoozed = assert_ok!(service.snooze(&thread_id, until).await);
        assert_eq!(snoozed.threads[0].state, ThreadState::Snoozed { until });
        assert_eq!(assert_some!(sub.next_change().await).revision, 1);

        let reopened = assert_ok!(service.clear_mark(&thread_id).await);
        assert_eq!(reopened.threads[0].state, ThreadState::Inbox);
        assert_eq!(assert_some!(sub.next_change().await).revision, 2);

        // Clearing a non-existent mark is a no-op with no notification.
        let unchanged = assert_ok!(service.clear_mark(&thread_id).await);
        assert_eq!(unchanged.revision, 2);
        assert!(!sub.has_changed());

        let settled = assert_ok!(service.settle(&thread_id).await);
        assert_eq!(settled.threads[0].state, ThreadState::Settled { at: now });
        assert_eq!(assert_some!(sub.next_change().await).revision, 3);

        let note = assert_ok!(service.add_note(Some(&thread_id), "Follow up").await);
        let after_add = assert_some!(sub.next_change().await);
        assert_eq!(after_add.revision, 4);
        assert_eq!(after_add.threads[0].contexts.len(), 2);

        let edited = assert_some!(assert_ok!(
            service.edit_note(&note.id, "Updated note").await
        ));
        assert_eq!(edited.text, "Updated note");
        assert_eq!(assert_some!(sub.next_change().await).revision, 5);

        assert_none!(assert_ok!(
            service
                .edit_note(&NoteId("missing".to_owned()), "No-op")
                .await
        ));
        assert!(!sub.has_changed());

        assert!(assert_ok!(service.delete_note(&note.id).await));
        let after_delete = assert_some!(sub.next_change().await);
        assert_eq!(after_delete.revision, 6);
        assert_eq!(after_delete.threads[0].contexts.len(), 1);
        assert_eq!(assert_ok!(store.list_notes().await), Vec::new());
    }

    fn message(from_me: bool, at: Timestamp, text: &str) -> Message {
        let author = if from_me {
            builders::me()
        } else {
            builders::person("dana", "Dana")
        };
        builders::message(&author, text, at)
    }

    fn slack(messages: Vec<Message>) -> Context {
        Context::Slack(SlackThread {
            channel_id: "C-INVOICES".to_owned(),
            thread_ts: "1.0".to_owned(),
            ..builders::slack(
                "invoicing",
                ChannelKind::Channel,
                messages,
                TicketKey::parse("OPS-1"),
            )
        })
    }

    /// Slack whose thread the test can add messages to between refreshes
    struct FakeSlack(Arc<Mutex<Vec<Message>>>);

    impl ContextSource for FakeSlack {
        fn source(&self) -> Source {
            Source::Slack
        }

        fn fetch(&self) -> impl Future<Output = std::result::Result<SourceFetch, SourceError>> {
            let messages = self.0.lock().expect("lock").clone();
            ready(Ok(SourceFetch::contexts(vec![slack(messages)])))
        }
    }

    /// An in-progress ticket and a Slack thread where the user asked a
    /// colleague something at 09:00, seen by a service whose clock reads 10:00
    async fn asked_service() -> (TempDir, Store, SyncService, Arc<Mutex<Vec<Message>>>) {
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let now = ts("2026-12-11T10:00:00Z");
        assert_ok!(store.set_read_since(now).await);
        assert_ok!(
            store
                .save_sync_snapshot(
                    Source::Jira,
                    &[ticket("OPS-1", ts("2026-12-11T08:00:00Z"))],
                    now
                )
                .await
        );
        let messages = Arc::new(Mutex::new(vec![message(
            true,
            ts("2026-12-11T09:00:00Z"),
            "Could you export the March ledger?",
        )]));
        let service = assert_ok!(
            SyncService::builder(store.clone())
                .jira_projects(["OPS"])
                .with_clock(move || now)
                .with_source(FakeSlack(Arc::clone(&messages)))
                .build()
                .await
        );
        assert_ok!(service.refresh().await);
        (dir, store, service, messages)
    }

    #[rstest]
    #[case::settle(None, ThreadState::Settled { at: ts("2026-12-11T10:00:00Z") })]
    #[case::done(Some(ContextStatus::Done), ThreadState::Inbox)]
    #[tokio::test]
    async fn settled_channel_replies_wait_for_a_new_mention_even_on_an_active_ticket(
        #[case] status: Option<ContextStatus>,
        #[case] expected: ThreadState,
    ) {
        let (_dir, store, service, messages) = asked_service().await;
        let thread_id = ThreadId::for_ticket(&assert_some!(TicketKey::parse("OPS-1")));
        let key = slack(Vec::new()).key();
        messages.lock().expect("lock").push(message(
            false,
            ts("2026-12-11T09:30:00Z"),
            "@Me the export is ready",
        ));
        assert_ok!(service.refresh().await);
        if status.is_some() {
            assert_ok!(service.set_context_status(&key, status).await);
        } else {
            assert_ok!(service.settle(&thread_id).await);
        }

        messages.lock().expect("lock").push(message(
            false,
            ts("2026-12-11T10:01:00Z"),
            "I also exported April",
        ));
        let quiet = assert_ok!(service.refresh().await);
        let thread = &quiet.snapshot.threads[0];
        assert_eq!(thread.state, expected);
        assert_eq!(thread.contexts[1].manual, status);
        assert_none!(thread.contexts[1].ask);
        assert_none!(thread.contexts[1].unread);

        messages.lock().expect("lock").extend([
            message(false, ts("2026-12-11T10:02:00Z"), "@Me can you check May?"),
            message(false, ts("2026-12-11T10:03:00Z"), "File is in the drive"),
        ]);
        let pinged = assert_ok!(service.refresh().await);
        let thread = &pinged.snapshot.threads[0];
        assert_eq!(thread.state, ThreadState::Inbox);
        assert_none!(thread.contexts[1].manual);
        assert_some!(thread.contexts[1].ask);
        assert_some!(thread.contexts[1].unread);
        assert!(assert_ok!(store.load_context_marks().await).is_empty());
    }

    #[tokio::test]
    async fn a_reply_ends_the_wait_and_forgets_its_reminder() {
        let (_dir, store, service, messages) = asked_service().await;
        let thread_id = ThreadId::for_ticket(&assert_some!(TicketKey::parse("OPS-1")));
        let remind_at = ts("2026-12-12T09:00:00Z");
        assert_eq!(service.snapshot().threads[0].state, ThreadState::Inbox);

        let waited = assert_ok!(service.wait(&thread_id, Some(remind_at)).await);
        assert_eq!(waited.threads[0].state, ThreadState::Waiting);

        let unchanged = assert_ok!(service.refresh().await);
        assert_eq!(unchanged.snapshot.threads[0].state, ThreadState::Waiting);
        assert_eq!(assert_ok!(store.load_waits().await).len(), 1);

        messages.lock().expect("lock").push(message(
            false,
            ts("2026-12-11T09:30:00Z"),
            "Exported, see the drive",
        ));
        let replied = assert_ok!(service.refresh().await);
        let thread = &replied.snapshot.threads[0];
        assert_eq!(thread.state, ThreadState::Inbox);
        assert_eq!(thread.waiting, None);
        assert_ok_eq!(store.load_waits().await, HashMap::new());
    }

    #[tokio::test]
    async fn waits_and_overdue_reminders_survive_a_restart() {
        let (dir, store, service, _messages) = asked_service().await;
        let thread_id = ThreadId::for_ticket(&assert_some!(TicketKey::parse("OPS-1")));
        let remind_at = ts("2026-12-11T12:00:00Z");
        assert_ok!(service.wait(&thread_id, Some(remind_at)).await);
        drop(service);

        for (now, expected) in [
            (ts("2026-12-11T11:00:00Z"), ThreadState::Waiting),
            (ts("2026-12-11T13:00:00Z"), ThreadState::Inbox),
        ] {
            let restarted = assert_ok!(
                SyncService::builder(store.clone())
                    .jira_projects(["OPS"])
                    .with_clock(move || now)
                    .build()
                    .await
            );
            let thread = &restarted.snapshot().threads[0];
            assert_eq!(thread.state, expected);
            assert_eq!(
                thread.waiting,
                Some(Waiting {
                    at: ts("2026-12-11T10:00:00Z"),
                    remind_at: Some(remind_at),
                })
            );
        }
        drop(dir);
    }

    #[tokio::test]
    async fn resuming_or_snoozing_replaces_the_wait() {
        let (_dir, store, service, _messages) = asked_service().await;
        let thread_id = ThreadId::for_ticket(&assert_some!(TicketKey::parse("OPS-1")));
        let until = ts("2026-12-12T09:00:00Z");

        assert_ok!(service.wait(&thread_id, None).await);
        let snoozed = assert_ok!(service.snooze(&thread_id, until).await);
        assert_eq!(snoozed.threads[0].state, ThreadState::Snoozed { until });
        assert_ok_eq!(store.load_waits().await, HashMap::new());

        let waited = assert_ok!(service.wait(&thread_id, None).await);
        assert_eq!(waited.threads[0].state, ThreadState::Waiting);
        assert_ok_eq!(store.load_marks().await, HashMap::new());

        let resumed = assert_ok!(service.clear_mark(&thread_id).await);
        assert_eq!(resumed.threads[0].state, ThreadState::Inbox);
        assert_ok_eq!(store.load_waits().await, HashMap::new());
    }
}
