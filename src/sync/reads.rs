//! What the user has read: contexts read after showing for a moment, and
//! marked unread by hand.

use crate::{
    domain::{Context, ThreadContext},
    engine,
    sync::{SyncService, error::Result, state::InboxSnapshot},
};
use jiff::Timestamp;
use std::{
    collections::HashSet,
    sync::{Arc, PoisonError},
};

impl SyncService {
    /// Marks each context in `seen` read through the latest activity the
    /// user saw in it, as [`crate::engine::latest_activity`] gives it, so
    /// activity that arrived since stays unread. `None` reads a context
    /// marked unread by hand that has no activity. Contexts that are gone or
    /// already read are skipped.
    ///
    /// # Errors
    ///
    /// [`crate::sync::SyncError::Store`] when the reads cannot be saved.
    pub async fn mark_read(
        &self,
        seen: &[(String, Option<Timestamp>)],
    ) -> Result<Arc<InboxSnapshot>> {
        let _mutation = self.inner.mutation_lock.lock().await;
        let current = self.snapshot();
        let keys = matching(
            &current,
            |key| seen.iter().any(|(seen, _)| seen == key),
            |context| context.unread.is_some(),
        );
        if keys.is_empty() {
            return Ok(current);
        }
        let since = self.read_since();
        let reads: Vec<(String, Timestamp)> = keys
            .into_iter()
            .map(|key| {
                let through = seen
                    .iter()
                    .find_map(|(seen, through)| (*seen == key).then_some(*through))
                    .flatten()
                    .unwrap_or(since);
                (key, through)
            })
            .collect();
        self.inner.store.mark_read(&reads).await?;
        Ok(self
            .inner
            .mutate_and_rebuild(|inputs| inputs.mark_read(&reads)))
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
        let keys = matching(
            &current,
            |key| context_keys.iter().any(|wanted| wanted == key),
            |context| context.unread.is_none() && !matches!(context.context, Context::Note(_)),
        );
        if keys.is_empty() {
            return Ok(current);
        }
        let since = self.read_since();
        self.inner.store.mark_unread(&keys, since).await?;
        Ok(self
            .inner
            .mutate_and_rebuild(|inputs| inputs.mark_unread(&keys)))
    }

    /// Records a read for each context with an ask that is read without a
    /// read of its own, such as a ticket from before the first launch or one
    /// the user answered. An ask counts as unread only until its context is
    /// first read, so without a read an edit would make it unread. Returns
    /// the snapshot when any were recorded.
    ///
    /// # Errors
    ///
    /// [`crate::sync::SyncError::Store`] when the reads cannot be saved.
    pub(super) async fn record_read_asks(&self) -> Result<Option<Arc<InboxSnapshot>>> {
        let _mutation = self.inner.mutation_lock.lock().await;
        let current = self.snapshot();
        let mut seen = HashSet::new();
        let mut reads: Vec<(String, Timestamp)> = current
            .threads
            .iter()
            .flat_map(|thread| &thread.contexts)
            .filter(|context| context.ask.is_some() && context.unread.is_none())
            .filter_map(|context| {
                let key = context.context.key();
                let through = engine::latest_activity(context)?;
                seen.insert(key.clone()).then_some((key, through))
            })
            .collect();
        {
            let state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            reads.retain(|(key, _)| !state.reads().contexts.contains_key(key));
            drop(state);
        }
        if reads.is_empty() {
            return Ok(None);
        }
        self.inner.store.mark_read(&reads).await?;
        Ok(Some(
            self.inner
                .mutate_and_rebuild(|inputs| inputs.mark_read(&reads)),
        ))
    }

    fn read_since(&self) -> Timestamp {
        self.inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reads()
            .since
    }
}

/// The keys of current contexts that `wanted` names and that pass `keep`,
/// each once
fn matching(
    snapshot: &InboxSnapshot,
    wanted: impl Fn(&str) -> bool,
    keep: impl Fn(&ThreadContext) -> bool,
) -> Vec<String> {
    let mut key_buf = String::new();
    let mut keys = Vec::new();
    for context in snapshot.threads.iter().flat_map(|thread| &thread.contexts) {
        context.context.write_key(&mut key_buf);
        if keep(context) && wanted(&key_buf) && !keys.contains(&key_buf) {
            keys.push(key_buf.clone());
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{
            ChannelKind, Discussion, Message, Person, Relations, SlackThread, StatusCategory,
            Thread, Ticket, TicketKey,
        },
        store::{Source, Store},
        sync::{ContextSource, SourceError, SourceFetch},
    };
    use claims::{assert_ok, assert_some};
    use std::{
        future::{Future, ready},
        sync::Mutex,
    };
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
        assert_ok!(store.set_read_since(ts("2026-12-14T09:00:00Z")).await);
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

        let pat_wrote = ts("2026-12-14T10:00:00Z");
        let seen = [(SLACK.to_owned(), Some(pat_wrote))];
        let read = assert_ok!(setup.service.mark_read(&seen).await);
        assert_eq!(slack_unread(&read), None);

        // Unread again, from where it was read, with no new message
        let unread = assert_ok!(setup.service.mark_unread(&[SLACK.to_owned()]).await);
        assert_eq!(slack_unread(&unread), Some(pat_wrote));

        let store = assert_ok!(Store::open(setup.dir.path().join("tocca.sqlite3")).await);
        let restarted = service(store, setup.clock).await;
        assert_eq!(slack_unread(&restarted.snapshot()), Some(pat_wrote));
        let read = assert_ok!(restarted.mark_read(&seen).await);
        assert_eq!(slack_unread(&read), None);
    }

    #[tokio::test]
    async fn a_read_stops_at_the_activity_the_user_saw() {
        let setup = setup().await;
        // The user saw the thread before Pat's 10:00 message reached tocca
        let saw = ts("2026-12-14T09:30:00Z");
        let read = assert_ok!(
            setup
                .service
                .mark_read(&[(SLACK.to_owned(), Some(saw))])
                .await
        );
        assert_eq!(slack_unread(&read), Some(saw));
    }

    /// Jira whose tickets a test can change between fetches
    struct FakeJira(Arc<Mutex<Vec<Context>>>);

    impl ContextSource for FakeJira {
        fn source(&self) -> Source {
            Source::Jira
        }

        fn fetch(&self) -> impl Future<Output = std::result::Result<SourceFetch, SourceError>> {
            ready(Ok(SourceFetch::contexts(
                self.0.lock().expect("lock").clone(),
            )))
        }
    }

    #[tokio::test]
    async fn an_edit_does_not_make_an_ask_from_before_the_first_launch_unread() {
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        assert_ok!(store.set_read_since(ts("2026-12-14T09:00:00Z")).await);
        let assigned = |at: &str| {
            Context::Ticket(Ticket {
                key: assert_some!(TicketKey::parse("OPS-7")),
                summary: "Rotate tokens".to_owned(),
                status: "To Do".to_owned(),
                category: StatusCategory::ToDo,
                url: "https://jira.example.test/browse/OPS-7".to_owned(),
                updated_at: ts(at),
                discussion: Discussion::default(),
                relations: Relations::default(),
                not_mine: false,
                unavailable: None,
            })
        };
        let jira = Arc::new(Mutex::new(vec![assigned("2026-12-14T08:00:00Z")]));
        let service = assert_ok!(
            SyncService::builder(store)
                .jira_projects(["OPS"])
                .with_clock(|| ts("2026-12-14T11:00:00Z"))
                .with_source(FakeJira(Arc::clone(&jira)))
                .build()
                .await
        );
        let ask = |snapshot: &InboxSnapshot| {
            let context = snapshot
                .threads
                .iter()
                .flat_map(|thread| &thread.contexts)
                .find(|context| matches!(context.context, Context::Ticket(_)));
            let context = assert_some!(context);
            (context.ask.is_some(), context.unread)
        };
        let report = assert_ok!(service.refresh().await);
        assert_eq!(ask(&report.snapshot), (true, None));

        *jira.lock().expect("lock") = vec![assigned("2026-12-14T10:30:00Z")];
        let report = assert_ok!(service.refresh().await);
        assert_eq!(ask(&report.snapshot), (true, None), "an edit is not news");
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
}
