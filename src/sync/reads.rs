//! What the user has read: contexts read after showing for a moment, marked
//! unread by hand, or all marked read at once.

use crate::{
    domain::{Context, ThreadContext},
    sync::{SyncService, error::Result, state::InboxSnapshot},
};
use std::sync::{Arc, PoisonError};

impl SyncService {
    /// Marks the contexts with `context_keys` read now. Keys of contexts
    /// that are gone or already read are skipped.
    ///
    /// # Errors
    ///
    /// [`crate::sync::SyncError::Store`] when the reads cannot be saved.
    pub async fn mark_read(&self, context_keys: &[String]) -> Result<Arc<InboxSnapshot>> {
        let _mutation = self.inner.mutation_lock.lock().await;
        let current = self.snapshot();
        let keys = matching(&current, context_keys, |context| context.unread.is_some());
        if keys.is_empty() {
            return Ok(current);
        }
        let now = (self.inner.clock)();
        self.inner.store.mark_read(&keys, now).await?;
        Ok(self
            .inner
            .mutate_and_rebuild(|inputs| inputs.mark_read(&keys, now)))
    }

    /// Marks the contexts with `context_keys` unread until the user reads
    /// them again. Keys of notes, of contexts that are gone, and of ones
    /// already unread are skipped.
    ///
    /// # Errors
    ///
    /// [`crate::sync::SyncError::Store`] when the marks cannot be saved.
    pub async fn mark_unread(&self, context_keys: &[String]) -> Result<Arc<InboxSnapshot>> {
        let _mutation = self.inner.mutation_lock.lock().await;
        let current = self.snapshot();
        let keys = matching(&current, context_keys, |context| {
            context.unread.is_none() && !matches!(context.context, Context::Note(_))
        });
        if keys.is_empty() {
            return Ok(current);
        }
        let since = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reads()
            .since;
        self.inner.store.mark_unread(&keys, since).await?;
        Ok(self
            .inner
            .mutate_and_rebuild(|inputs| inputs.mark_unread(&keys)))
    }

    /// Counts everything up to now as read, including contexts the user
    /// marked unread
    ///
    /// # Errors
    ///
    /// [`crate::sync::SyncError::Store`] when the reads cannot be saved.
    pub async fn mark_all_read(&self) -> Result<Arc<InboxSnapshot>> {
        let _mutation = self.inner.mutation_lock.lock().await;
        let now = (self.inner.clock)();
        self.inner.store.mark_all_read(now).await?;
        Ok(self
            .inner
            .mutate_and_rebuild(|inputs| inputs.mark_all_read(now)))
    }
}

/// The keys among `wanted` of current contexts that pass `keep`, each once
fn matching(
    snapshot: &InboxSnapshot,
    wanted: &[String],
    keep: impl Fn(&ThreadContext) -> bool,
) -> Vec<String> {
    let mut key_buf = String::new();
    let mut keys = Vec::new();
    for context in snapshot.threads.iter().flat_map(|thread| &thread.contexts) {
        context.context.write_key(&mut key_buf);
        if keep(context) && wanted.contains(&key_buf) && !keys.contains(&key_buf) {
            keys.push(key_buf.clone());
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{ChannelKind, Message, Person, SlackThread, Thread},
        store::{Source, Store},
    };
    use claims::{assert_ok, assert_some};
    use jiff::Timestamp;
    use std::sync::Mutex;
    use tempfile::{TempDir, tempdir};

    const SLACK: &str = "slack:C1/1.0";

    fn ts(raw: &str) -> Timestamp {
        assert_ok!(raw.parse())
    }

    fn slack(said: &[(bool, &str)]) -> Context {
        Context::Slack(SlackThread {
            channel_id: "C1".to_owned(),
            channel_name: "releases".to_owned(),
            kind: ChannelKind::Channel,
            thread_ts: "1.0".to_owned(),
            permalink: "https://slack.example.test/1".to_owned(),
            messages: said
                .iter()
                .map(|&(from_me, at)| Message {
                    author: Person {
                        id: if from_me { "me" } else { "pat" }.to_owned(),
                        name: "Pat".to_owned(),
                    },
                    from_me,
                    text: "Is the release branch cut?".to_owned(),
                    at: ts(at),
                    url: None,
                    mentions_me: false,
                })
                .collect(),
            ticket: None,
            skipped: 0,
        })
    }

    struct Setup {
        dir: TempDir,
        service: SyncService,
        clock: Arc<Mutex<Timestamp>>,
    }

    /// A service over a Slack thread Pat wrote in at 10:00 and a note, with
    /// everything before 09:00 counted as read
    async fn setup() -> Setup {
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let synced = ts("2026-12-14T10:05:00Z");
        assert_ok!(
            store
                .save_sync_snapshot(
                    Source::Slack,
                    &[slack(&[(false, "2026-12-14T10:00:00Z")])],
                    synced,
                )
                .await
        );
        assert_ok!(
            store
                .create_note(None, "Ask about the release", synced)
                .await
        );
        assert_ok!(store.mark_all_read(ts("2026-12-14T09:00:00Z")).await);
        let clock = Arc::new(Mutex::new(ts("2026-12-14T11:00:00Z")));
        let service = service(store, Arc::clone(&clock)).await;
        Setup {
            dir,
            service,
            clock,
        }
    }

    async fn service(store: Store, clock: Arc<Mutex<Timestamp>>) -> SyncService {
        assert_ok!(
            SyncService::builder(store)
                .with_clock(move || *clock.lock().expect("lock"))
                .build()
                .await
        )
    }

    fn slack_unread(snapshot: &InboxSnapshot) -> Option<Timestamp> {
        let thread: &Thread = assert_some!(
            snapshot
                .threads
                .iter()
                .find(|thread| thread.id.as_str() == SLACK)
        );
        assert_some!(thread.contexts.first()).unread
    }

    fn note_key(snapshot: &InboxSnapshot) -> String {
        let note = snapshot
            .threads
            .iter()
            .flat_map(|thread| &thread.contexts)
            .find(|context| matches!(context.context, Context::Note(_)));
        assert_some!(note).context.key()
    }

    #[tokio::test]
    async fn reading_and_marking_unread_last_across_restarts() {
        let setup = setup().await;
        let since = ts("2026-12-14T09:00:00Z");
        assert_eq!(slack_unread(&setup.service.snapshot()), Some(since));

        let read = assert_ok!(setup.service.mark_read(&[SLACK.to_owned()]).await);
        assert_eq!(slack_unread(&read), None);

        // Unread again, from when it was read, with no new message
        let unread = assert_ok!(setup.service.mark_unread(&[SLACK.to_owned()]).await);
        let read_at = ts("2026-12-14T11:00:00Z");
        assert_eq!(slack_unread(&unread), Some(read_at));

        let store = assert_ok!(Store::open(setup.dir.path().join("tocca.sqlite3")).await);
        let restarted = service(store, setup.clock).await;
        assert_eq!(slack_unread(&restarted.snapshot()), Some(read_at));
    }

    #[tokio::test]
    async fn notes_and_unknown_contexts_stay_as_they_are() {
        let setup = setup().await;
        let before = setup.service.snapshot();
        let note = note_key(&before);

        let after = assert_ok!(
            setup
                .service
                .mark_unread(&[note, "slack:C9/9.0".to_owned()])
                .await
        );
        assert_eq!(after.revision, before.revision, "nothing to change");
        assert!(
            after
                .threads
                .iter()
                .flat_map(|thread| &thread.contexts)
                .all(|context| matches!(context.context, Context::Slack(_))
                    || context.unread.is_none())
        );
    }

    #[tokio::test]
    async fn marking_everything_read_clears_marks_made_by_hand() {
        let setup = setup().await;
        assert_ok!(setup.service.mark_read(&[SLACK.to_owned()]).await);
        assert_ok!(setup.service.mark_unread(&[SLACK.to_owned()]).await);
        *setup.clock.lock().expect("lock") = ts("2026-12-14T12:00:00Z");

        let all = assert_ok!(setup.service.mark_all_read().await);
        assert_eq!(slack_unread(&all), None);
    }
}
