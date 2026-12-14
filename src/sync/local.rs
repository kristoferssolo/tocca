use crate::{
    domain::{Mark, Note, NoteId, ThreadId},
    sync::{SyncService, error::Result, state::InboxSnapshot},
};
use jiff::Timestamp;
use std::sync::Arc;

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

    /// Unsnooze or reopen `thread_id` by clearing its manual [`Mark`]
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
        domain::{Context, Discussion, Relations, StatusCategory, ThreadState, Ticket, TicketKey},
        store::{Source, Store},
    };
    use claims::{assert_none, assert_ok, assert_some};
    use tempfile::tempdir;

    fn ts(raw: &str) -> Timestamp {
        assert_ok!(raw.parse())
    }

    fn ticket(key: &str, at: Timestamp) -> Context {
        Context::Ticket(Ticket {
            key: TicketKey::parse(key).expect("valid key"),
            summary: "Ship feature".to_owned(),
            status: "In Progress".to_owned(),
            category: StatusCategory::InProgress,
            url: format!("https://jira.example.test/browse/{key}"),
            updated_at: at,
            discussion: Discussion::default(),
            relations: Relations::default(),
            not_mine: false,
            unavailable: None,
        })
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
}
