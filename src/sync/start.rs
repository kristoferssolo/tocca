//! Statuses the user sets on single contexts, and Start, which takes up a
//! work item's asks.

use crate::{
    domain::{
        Context, ContextMark, ContextStatus, StatusCategory, Thread, ThreadId, TicketKey, Turn,
    },
    engine::incoming_at,
    store::Source,
    sync::{
        SyncService,
        error::{Result, SourceError, SyncError},
        state::InboxSnapshot,
    },
};
use jiff::Timestamp;
use std::sync::{Arc, PoisonError};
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
            let marks: Vec<(String, ContextMark)> = thread
                .contexts
                .iter()
                .filter(|context| context.ask.is_some())
                .map(|context| {
                    let mark =
                        self.mark_now(&context.context, ContextStatus::NeedsReply, context.turn);
                    (context.context.key(), mark)
                })
                .collect();
            self.inner.store.set_context_marks(&marks).await?;
            if !marks.is_empty() {
                self.inner.mutate_and_rebuild(|inputs| {
                    for (key, mark) in marks {
                        inputs.set_context_mark(key, mark);
                    }
                });
            }
        }
        if !to_start.is_empty() && self.inner.sources.contains_key(&Source::Jira) {
            // The move already succeeded; a failed fetch shows in the sync status
            self.inner.refresh_selected(&[Source::Jira]).await?;
        }
        Ok(self.snapshot())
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

    async fn transition(&self, key: &TicketKey, to_status: &str) -> Result<()> {
        let transitioner = self
            .inner
            .ticket_transitioner
            .as_ref()
            .map(Arc::clone)
            .ok_or(SyncError::SourceNotConfigured(Source::Jira))?;
        let timeout = self.inner.source_timeout;
        match time::timeout(timeout, transitioner.transition_ticket(key, to_status)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(SyncError::ActionFailed {
                source: Source::Jira,
                error,
            }),
            Err(_) => Err(SyncError::ActionFailed {
                source: Source::Jira,
                error: SourceError::timeout(Source::Jira, timeout),
            }),
        }
    }
}

/// The user's tickets of `thread` that are still to do. A ticket added by
/// hand that is assigned to someone else stays where it is.
fn tickets_to_start(thread: &Thread) -> Vec<TicketKey> {
    thread
        .contexts
        .iter()
        .filter_map(|context| match &context.context {
            Context::Ticket(ticket)
                if ticket.category == StatusCategory::ToDo && !ticket.not_mine =>
            {
                Some(ticket.key.clone())
            }
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{
            ChannelKind, Discussion, Message, Person, Relations, SlackThread, ThreadContext,
            ThreadState, Ticket,
        },
        store::Store,
        sync::{ContextSource, SourceFetch, TicketTransitioner},
    };
    use claims::{assert_err, assert_matches, assert_ok, assert_some};
    use std::{
        future::{Future, ready},
        slice,
        sync::{
            Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
    };
    use tempfile::{TempDir, tempdir};

    const KEY: &str = "OPS-7";

    fn ts(raw: &str) -> Timestamp {
        assert_ok!(raw.parse())
    }

    fn key() -> TicketKey {
        assert_some!(TicketKey::parse(KEY))
    }

    fn ticket(status: &str, at: Timestamp) -> Context {
        let category = match status {
            "To Do" => StatusCategory::ToDo,
            _ => StatusCategory::InProgress,
        };
        Context::Ticket(Ticket {
            key: key(),
            summary: "Rotate callback tokens".to_owned(),
            status: status.to_owned(),
            category,
            url: format!("https://jira.example.test/browse/{KEY}"),
            updated_at: at,
            discussion: Discussion::default(),
            relations: Relations::default(),
            not_mine: false,
            unavailable: None,
        })
    }

    fn slack(messages: &[(bool, Timestamp)]) -> Context {
        Context::Slack(SlackThread {
            channel_id: "C1".to_owned(),
            channel_name: "code-reviews".to_owned(),
            kind: ChannelKind::Channel,
            thread_ts: "1.0".to_owned(),
            permalink: "https://slack.example.test/1".to_owned(),
            messages: messages
                .iter()
                .map(|&(from_me, at)| Message {
                    author: Person {
                        id: if from_me { "me" } else { "pat" }.to_owned(),
                        name: "Pat".to_owned(),
                    },
                    from_me,
                    text: format!("About {KEY}"),
                    at,
                    url: None,
                    mentions_me: !from_me,
                })
                .collect(),
            ticket: Some(key()),
            skipped: 0,
        })
    }

    /// Jira with one ticket whose transitions it counts, and can refuse
    struct FakeJira {
        status: Mutex<String>,
        transitions: Arc<AtomicUsize>,
        refuse: Arc<AtomicBool>,
        at: Timestamp,
    }

    impl ContextSource for FakeJira {
        fn source(&self) -> Source {
            Source::Jira
        }

        fn fetch(&self) -> impl Future<Output = std::result::Result<SourceFetch, SourceError>> {
            let status = self.status.lock().expect("lock").clone();
            ready(Ok(SourceFetch::contexts(vec![ticket(&status, self.at)])))
        }
    }

    impl TicketTransitioner for FakeJira {
        fn transition_ticket(
            &self,
            _key: &TicketKey,
            to_status: &str,
        ) -> impl Future<Output = std::result::Result<(), SourceError>> {
            if self.refuse.load(Ordering::SeqCst) {
                return ready(Err(SourceError::new("no transition to In Progress")));
            }
            self.transitions.fetch_add(1, Ordering::SeqCst);
            to_status.clone_into(&mut self.status.lock().expect("lock"));
            ready(Ok(()))
        }
    }

    /// Slack whose threads a test can change between fetches
    struct FakeSlack {
        contexts: Arc<Mutex<Vec<Context>>>,
    }

    impl ContextSource for FakeSlack {
        fn source(&self) -> Source {
            Source::Slack
        }

        fn fetch(&self) -> impl Future<Output = std::result::Result<SourceFetch, SourceError>> {
            ready(Ok(SourceFetch::contexts(
                self.contexts.lock().expect("lock").clone(),
            )))
        }
    }

    struct Setup {
        _dir: TempDir,
        store: Store,
        service: SyncService,
        transitions: Arc<AtomicUsize>,
        refuse: Arc<AtomicBool>,
        slack: Arc<Mutex<Vec<Context>>>,
    }

    async fn setup(status: &str, slack_context: Context) -> Setup {
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let now = ts("2026-12-14T10:00:00Z");
        let earlier = ts("2026-12-14T09:00:00Z");
        assert_ok!(
            store
                .save_sync_snapshot(Source::Jira, &[ticket(status, earlier)], earlier)
                .await
        );
        assert_ok!(
            store
                .save_sync_snapshot(Source::Slack, slice::from_ref(&slack_context), earlier)
                .await
        );
        let transitions = Arc::new(AtomicUsize::new(0));
        let refuse = Arc::new(AtomicBool::new(false));
        let slack = Arc::new(Mutex::new(vec![slack_context]));
        let service = assert_ok!(
            SyncService::builder(store.clone())
                .jira_projects(["OPS"])
                .with_clock(move || now)
                .with_jira_action_source(FakeJira {
                    status: Mutex::new(status.to_owned()),
                    transitions: Arc::clone(&transitions),
                    refuse: Arc::clone(&refuse),
                    at: earlier,
                })
                .with_source(FakeSlack {
                    contexts: Arc::clone(&slack),
                })
                .build()
                .await
        );
        Setup {
            _dir: dir,
            store,
            service,
            transitions,
            refuse,
            slack,
        }
    }

    fn only_thread(snapshot: &Arc<InboxSnapshot>) -> Arc<Thread> {
        assert_eq!(snapshot.threads.len(), 1);
        Arc::clone(assert_some!(snapshot.threads.first()))
    }

    fn statuses(thread: &Thread) -> Vec<(Turn, Option<ContextStatus>)> {
        thread
            .contexts
            .iter()
            .map(|context| (context.turn, context.manual))
            .collect()
    }

    #[test]
    fn start_leaves_added_tickets_of_others_alone() {
        let entry = |context| ThreadContext {
            context,
            turn: Turn::New,
            manual: None,
            ask: None,
            placed: None,
        };
        let mut theirs = ticket("To Do", ts("2026-12-14T09:00:00Z"));
        if let Context::Ticket(ticket) = &mut theirs {
            ticket.key = assert_some!(TicketKey::parse("OPS-8"));
            ticket.not_mine = true;
        }
        let thread = Thread {
            id: ThreadId::for_ticket(&key()),
            title: "Rotate callback tokens".to_owned(),
            project: None,
            contexts: vec![
                entry(ticket("To Do", ts("2026-12-14T09:00:00Z"))),
                entry(theirs),
            ],
            state: ThreadState::Todo,
            actions: Vec::new(),
            automatic: Vec::new(),
            updated_at: ts("2026-12-14T09:00:00Z"),
        };
        assert_eq!(tickets_to_start(&thread), [key()]);
    }

    #[tokio::test]
    async fn start_moves_a_to_do_ticket_once_and_takes_up_the_asks() {
        let asked = slack(&[(false, ts("2026-12-14T09:30:00Z"))]);
        let setup = setup("To Do", asked).await;
        let id = ThreadId::for_ticket(&key());
        assert_eq!(
            only_thread(&setup.service.snapshot()).state,
            ThreadState::Todo
        );

        let thread = only_thread(&assert_ok!(setup.service.start(&id).await));
        assert_eq!(setup.transitions.load(Ordering::SeqCst), 1);
        assert_eq!(thread.state, ThreadState::Inbox);
        assert_eq!(
            statuses(&thread),
            [
                (Turn::Mine, None),
                (Turn::Mine, Some(ContextStatus::NeedsReply))
            ]
        );
        assert!(thread.contexts.iter().all(|context| context.ask.is_none()));

        // A second click finds the ticket in progress and moves nothing
        assert_ok!(setup.service.start(&id).await);
        assert_eq!(setup.transitions.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_refused_move_changes_nothing_and_can_be_retried() {
        let asked = slack(&[(false, ts("2026-12-14T09:30:00Z"))]);
        let setup = setup("To Do", asked).await;
        let id = ThreadId::for_ticket(&key());
        setup.refuse.store(true, Ordering::SeqCst);

        let error = assert_err!(setup.service.start(&id).await);
        assert_matches!(
            error,
            SyncError::ActionFailed {
                source: Source::Jira,
                ..
            }
        );
        let thread = only_thread(&setup.service.snapshot());
        assert_eq!(thread.state, ThreadState::Todo);
        assert_eq!(statuses(&thread), [(Turn::New, None), (Turn::New, None)]);
        assert!(assert_ok!(setup.store.load_context_marks().await).is_empty());

        setup.refuse.store(false, Ordering::SeqCst);
        let thread = only_thread(&assert_ok!(setup.service.start(&id).await));
        assert_eq!(thread.state, ThreadState::Inbox);
    }

    #[tokio::test]
    async fn start_leaves_tickets_past_to_do_where_they_are() {
        let asked = slack(&[(false, ts("2026-12-14T09:30:00Z"))]);
        let setup = setup("QA", asked).await;
        let thread = only_thread(&assert_ok!(
            setup.service.start(&ThreadId::for_ticket(&key())).await
        ));
        assert_eq!(setup.transitions.load(Ordering::SeqCst), 0);
        assert_eq!(
            statuses(&thread),
            [
                (Turn::Mine, None),
                (Turn::Mine, Some(ContextStatus::NeedsReply))
            ]
        );
    }

    #[tokio::test]
    async fn a_waiting_status_lasts_across_restarts_until_someone_answers() {
        let posted_at = ts("2026-12-14T09:30:00Z");
        let posted = slack(&[(true, posted_at)]);
        let context_key = posted.key();
        let setup = setup("QA", posted).await;

        let thread = only_thread(&assert_ok!(
            setup
                .service
                .set_context_status(&context_key, Some(ContextStatus::Waiting))
                .await
        ));
        assert_eq!(
            statuses(&thread).last().copied(),
            Some((Turn::Theirs, Some(ContextStatus::Waiting)))
        );

        let restarted = assert_ok!(SyncService::builder(setup.store.clone()).build().await);
        let thread = only_thread(&restarted.snapshot());
        assert_eq!(
            thread.contexts.last().and_then(|context| context.manual),
            Some(ContextStatus::Waiting)
        );

        // A reply addressed to the user ends the status and the mark is forgotten
        *setup.slack.lock().expect("lock") = vec![slack(&[
            (true, posted_at),
            (false, ts("2026-12-14T09:45:00Z")),
        ])];
        let report = assert_ok!(setup.service.refresh_source(Source::Slack).await);
        let thread = only_thread(&report.snapshot);
        assert_eq!(statuses(&thread).last().copied(), Some((Turn::New, None)));
        assert!(assert_ok!(setup.store.load_context_marks().await).is_empty());
    }

    #[tokio::test]
    async fn automatic_hands_a_status_back() {
        let posted = slack(&[(true, ts("2026-12-14T09:30:00Z"))]);
        let context_key = posted.key();
        let setup = setup("QA", posted).await;
        assert_ok!(
            setup
                .service
                .set_context_status(&context_key, Some(ContextStatus::Done))
                .await
        );
        let thread = only_thread(&assert_ok!(
            setup.service.set_context_status(&context_key, None).await
        ));
        assert_eq!(statuses(&thread).last().copied(), Some((Turn::Done, None)));
        assert!(assert_ok!(setup.store.load_context_marks().await).is_empty());

        let error = assert_err!(
            setup
                .service
                .set_context_status("slack:gone/1", Some(ContextStatus::Done))
                .await
        );
        assert_matches!(error, SyncError::UnknownContext(_));
    }
    /// A DM conversation in `D1` with `ada`, rooted at `thread_ts`, or a
    /// merged DM row for an empty one
    fn dm(thread_ts: &str, said: &[(bool, &str, &str)], ticket: Option<&str>) -> Context {
        Context::Slack(SlackThread {
            channel_id: "D1".to_owned(),
            channel_name: "ada".to_owned(),
            kind: ChannelKind::DirectMessage,
            thread_ts: thread_ts.to_owned(),
            permalink: format!("https://slack.example.test/D1/{thread_ts}"),
            messages: said
                .iter()
                .map(|&(from_me, text, at)| Message {
                    author: Person {
                        id: if from_me { "me" } else { "ada" }.to_owned(),
                        name: "Ada".to_owned(),
                    },
                    from_me,
                    text: text.to_owned(),
                    at: ts(at),
                    url: None,
                    mentions_me: false,
                })
                .collect(),
            ticket: ticket.and_then(TicketKey::parse),
            skipped: 0,
        })
    }

    #[tokio::test]
    async fn splitting_a_merged_dm_keeps_old_answers_without_moving_statuses() {
        const READY: (bool, &str, &str) = (false, "Is OPS-7 ready?", "2026-12-14T09:00:00Z");
        const LUNCH: (bool, &str, &str) = (false, "Lunch?", "2026-12-14T09:05:00Z");
        const SURE: (bool, &str, &str) = (true, "Sure", "2026-12-14T09:10:00Z");
        const BROKE: (bool, &str, &str) = (false, "The export broke", "2026-12-14T09:20:00Z");
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let merged = dm("", &[READY, LUNCH, SURE, BROKE], Some(KEY));
        let synced = ts("2026-12-14T09:30:00Z");
        assert_ok!(
            store
                .save_sync_snapshot(Source::Slack, slice::from_ref(&merged), synced)
                .await
        );
        let old_status = ContextMark {
            status: ContextStatus::Waiting,
            auto: Turn::New,
            at: synced,
        };
        assert_ok!(store.set_context_mark(&merged.key(), old_status).await);

        let ready = dm("1.0", &[READY], Some(KEY));
        let lunch = dm("2.0", &[LUNCH, SURE], None);
        let broke = dm("3.0", &[BROKE], None);
        let split = vec![ready.clone(), lunch.clone(), broke.clone()];
        let now = ts("2026-12-14T10:00:00Z");
        let build = |store: Store| {
            SyncService::builder(store)
                .jira_projects(["OPS"])
                .with_clock(move || now)
                .with_source(FakeSlack {
                    contexts: Arc::new(Mutex::new(split.clone())),
                })
                .build()
        };
        let service = assert_ok!(build(store.clone()).await);

        let statuses =
            |snapshot: &InboxSnapshot| -> Vec<(String, String, Turn, Option<ContextStatus>, bool)> {
                let mut statuses: Vec<_> = snapshot
                    .threads
                    .iter()
                    .flat_map(|thread| {
                        thread.contexts.iter().map(|context| {
                            (
                                thread.id.as_str().to_owned(),
                                context.context.key(),
                                context.turn,
                                context.manual,
                                context.ask.is_some(),
                            )
                        })
                    })
                    .collect();
                statuses.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
                statuses
            };
        let expected = vec![
            (
                "slack:D1/2.0".to_owned(),
                lunch.key(),
                Turn::Done,
                None,
                false,
            ),
            (
                "slack:D1/3.0".to_owned(),
                broke.key(),
                Turn::New,
                None,
                true,
            ),
            (
                format!("ticket:{KEY}"),
                ready.key(),
                Turn::Done,
                Some(ContextStatus::Done),
                false,
            ),
        ];
        for _ in 0..2 {
            let report = assert_ok!(service.refresh_source(Source::Slack).await);
            assert_eq!(statuses(&report.snapshot), expected);
        }
        let marks = assert_ok!(store.load_context_marks().await);
        let keys: Vec<&String> = marks.keys().collect();
        assert_eq!(
            keys,
            [&ready.key()],
            "the merged row's status is dropped, not moved"
        );

        let restarted = assert_ok!(build(store).await);
        assert_eq!(statuses(&restarted.snapshot()), expected);
    }
}
