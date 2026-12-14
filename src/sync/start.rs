//! Statuses the user sets on single contexts, and Start, which takes up a
//! work item's asks. A ticket the user moves past to do in Jira itself takes
//! up its work item's asks the same way.

use crate::{
    domain::{
        Context, ContextMark, ContextStatus, StatusCategory, Thread, ThreadContext, ThreadId,
        TicketKey, Turn,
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
use std::{
    collections::HashMap,
    mem,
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
    /// refresh saw leave to do, as [`Self::start`] does after its move.
    /// Returns the snapshot when any were taken up.
    ///
    /// Only asks that had arrived when the refresh saw the move are taken
    /// up, so one that came later still asks. A failed save keeps the moves
    /// for the next refresh.
    pub(super) async fn take_up_moved_tickets(&self) -> Result<Option<Arc<InboxSnapshot>>> {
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
                    Context::Ticket(ticket) => seen.get(&ticket.key).copied(),
                    _ => None,
                })
                .max();
            thread.contexts.iter().filter(move |context| {
                seen_at.is_some_and(|seen_at| context.ask.is_some_and(|ask| ask <= seen_at))
            })
        });
        let marks = self.take_up_marks(asks);
        let taken_up = self.save_take_up(marks).await;
        if taken_up.is_err() {
            self.inner
                .ticket_moves
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .restore(seen);
        }
        taken_up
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

/// Moves of the user's tickets out of to do that Jira refreshes see
#[derive(Debug, Default)]
pub(super) struct TicketMoves {
    /// Tickets Tocca itself moves, with when the move finished, until a
    /// fetch settles them
    by_tocca: HashMap<TicketKey, Option<Timestamp>>,
    /// Tickets seen leaving to do, with when, whose asks are not taken up yet
    seen: HashMap<TicketKey, Timestamp>,
}

impl TicketMoves {
    fn begin(&mut self, key: TicketKey) {
        self.by_tocca.insert(key, None);
    }

    fn finish(&mut self, key: &TicketKey, at: Timestamp) {
        if let Some(finished_at) = self.by_tocca.get_mut(key) {
            *finished_at = Some(at);
        }
    }

    fn abandon(&mut self, key: &TicketKey) {
        self.by_tocca.remove(key);
    }

    /// The tickets Tocca moves that `incoming` Jira contexts settle: past to
    /// do, or back in to do by a change after the move finished. A to-do
    /// ticket last changed before then is a stale search result.
    pub(super) fn ended_by_tocca(&self, incoming: &[Context]) -> Vec<TicketKey> {
        if self.by_tocca.is_empty() {
            return Vec::new();
        }
        incoming
            .iter()
            .filter_map(|context| {
                let Context::Ticket(ticket) = context else {
                    return None;
                };
                let finished_at = self.by_tocca.get(&ticket.key)?;
                let settled = ticket.category != StatusCategory::ToDo
                    || finished_at.is_some_and(|finished_at| ticket.updated_at > finished_at);
                settled.then(|| ticket.key.clone())
            })
            .collect()
    }

    /// Records the tickets in `left` as seen leaving to do at `at`, except
    /// those in `ended`, Tocca's own moves, which end
    pub(super) fn observe(&mut self, left: Vec<TicketKey>, ended: &[TicketKey], at: Timestamp) {
        for key in ended {
            self.by_tocca.remove(key);
        }
        for key in left {
            if !ended.contains(&key) {
                self.seen.insert(key, at);
            }
        }
    }

    fn has_seen(&self) -> bool {
        !self.seen.is_empty()
    }

    fn take_seen(&mut self) -> HashMap<TicketKey, Timestamp> {
        mem::take(&mut self.seen)
    }

    /// Puts back moves whose take-up failed, unless a later one replaced them
    fn restore(&mut self, seen: HashMap<TicketKey, Timestamp>) {
        for (key, at) in seen {
            self.seen.entry(key).or_insert(at);
        }
    }
}

/// The tickets of `thread` that Start moves in Jira.
fn tickets_to_start(thread: &Thread) -> Vec<TicketKey> {
    thread
        .contexts
        .iter()
        .filter_map(|context| match &context.context {
            Context::Ticket(ticket) if ticket.moves_on_start() => Some(ticket.key.clone()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{
            Action, ChannelKind, Discussion, Message, Person, Placement, Relations, SlackThread,
            StatusCategory, ThreadContext, ThreadState, Ticket,
        },
        store::Store,
        sync::{ContextSource, SourceFetch, TicketTransitioner},
    };
    use claims::{assert_err, assert_matches, assert_ok, assert_some};
    use rstest::rstest;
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
        status: Arc<Mutex<String>>,
        not_mine: bool,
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
            let mut context = ticket(&status, self.at);
            if let Context::Ticket(ticket) = &mut context {
                ticket.not_mine = self.not_mine;
            }
            ready(Ok(SourceFetch::contexts(vec![context])))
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
        jira_status: Arc<Mutex<String>>,
    }

    async fn setup(status: &str, slack_context: Context) -> Setup {
        setup_with(Some(status), status, false, slack_context).await
    }

    /// A service whose Jira cache holds the ticket at `cached` and whose
    /// Jira returns it at `status`, assigned to someone else when `not_mine`
    async fn setup_with(
        cached: Option<&str>,
        status: &str,
        not_mine: bool,
        slack_context: Context,
    ) -> Setup {
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let now = ts("2026-12-14T10:00:00Z");
        let earlier = ts("2026-12-14T09:00:00Z");
        let cached = cached
            .map(|cached| {
                let mut context = ticket(cached, earlier);
                if let Context::Ticket(ticket) = &mut context {
                    ticket.not_mine = not_mine;
                }
                context
            })
            .into_iter()
            .collect::<Vec<_>>();
        assert_ok!(
            store
                .save_sync_snapshot(Source::Jira, &cached, earlier)
                .await
        );
        if not_mine {
            // Only a ticket the user added by hand can be someone else's
            let added = Placement {
                target: None,
                added_at: Some(earlier),
            };
            assert_ok!(store.set_placement(&format!("ticket:{KEY}"), &added).await);
        }
        assert_ok!(
            store
                .save_sync_snapshot(Source::Slack, slice::from_ref(&slack_context), earlier)
                .await
        );
        let transitions = Arc::new(AtomicUsize::new(0));
        let refuse = Arc::new(AtomicBool::new(false));
        let slack = Arc::new(Mutex::new(vec![slack_context]));
        let jira_status = Arc::new(Mutex::new(status.to_owned()));
        let service = assert_ok!(
            SyncService::builder(store.clone())
                .jira_projects(["OPS"])
                .with_clock(move || now)
                .with_jira_action_source(FakeJira {
                    status: Arc::clone(&jira_status),
                    not_mine,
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
            jira_status,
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

    /// The turn, status, and whether it asks something of the Slack context
    fn slack_status(thread: &Thread) -> (Turn, Option<ContextStatus>, bool) {
        let context = assert_some!(
            thread
                .contexts
                .iter()
                .find(|context| matches!(context.context, Context::Slack(_)))
        );
        (context.turn, context.manual, context.ask.is_some())
    }

    #[test]
    fn start_leaves_added_tickets_of_others_alone() {
        let entry = |context| ThreadContext {
            context,
            turn: Turn::New,
            manual: None,
            ask: None,
            placed: None,
            unread: None,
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
            waiting: None,
            asked: None,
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
    async fn a_move_made_in_jira_takes_up_the_asks_once() {
        let asked = slack(&[(false, ts("2026-12-14T09:30:00Z"))]);
        let setup = setup("To Do", asked).await;
        assert_eq!(
            only_thread(&setup.service.snapshot()).state,
            ThreadState::Todo
        );

        "In Progress".clone_into(&mut setup.jira_status.lock().expect("lock"));
        let report = assert_ok!(setup.service.refresh_source(Source::Jira).await);
        let thread = only_thread(&report.snapshot);
        assert_eq!(setup.transitions.load(Ordering::SeqCst), 0);
        assert_eq!(thread.state, ThreadState::Inbox);
        assert_eq!(
            slack_status(&thread),
            (Turn::Mine, Some(ContextStatus::NeedsReply), false)
        );
        let marks = assert_ok!(setup.store.load_context_marks().await);
        assert_eq!(marks.len(), 1);

        // The next refresh sees no move and marks nothing again
        let report = assert_ok!(setup.service.refresh_source(Source::Jira).await);
        assert_eq!(statuses(&only_thread(&report.snapshot)), statuses(&thread));
        assert_eq!(assert_ok!(setup.store.load_context_marks().await), marks);
    }

    #[tokio::test]
    async fn an_ask_after_a_move_made_in_jira_asks_again() {
        let asked_at = ts("2026-12-14T09:30:00Z");
        let setup = setup("To Do", slack(&[(false, asked_at)])).await;
        "In Progress".clone_into(&mut setup.jira_status.lock().expect("lock"));
        let report = assert_ok!(setup.service.refresh_source(Source::Jira).await);
        assert_eq!(
            slack_status(&only_thread(&report.snapshot)),
            (Turn::Mine, Some(ContextStatus::NeedsReply), false)
        );

        *setup.slack.lock().expect("lock") = vec![slack(&[
            (false, asked_at),
            (false, ts("2026-12-14T10:30:00Z")),
        ])];
        let report = assert_ok!(setup.service.refresh_source(Source::Slack).await);
        let thread = only_thread(&report.snapshot);
        assert_eq!(slack_status(&thread), (Turn::New, None, true));
        assert!(assert_ok!(setup.store.load_context_marks().await).is_empty());
    }

    #[tokio::test]
    async fn an_ask_after_a_jira_move_was_seen_still_asks() {
        let asked_at = ts("2026-12-14T09:30:00Z");
        let setup = setup("To Do", slack(&[(false, asked_at)])).await;
        "In Progress".clone_into(&mut setup.jira_status.lock().expect("lock"));
        // A refresh after an action sees the move but leaves it to the next one
        assert_ok!(setup.service.inner.refresh_selected(&[Source::Jira]).await);

        *setup.slack.lock().expect("lock") = vec![slack(&[
            (false, asked_at),
            (false, ts("2026-12-14T10:30:00Z")),
        ])];
        let report = assert_ok!(setup.service.refresh_source(Source::Slack).await);
        assert_eq!(
            slack_status(&only_thread(&report.snapshot)),
            (Turn::New, None, true)
        );
        assert!(assert_ok!(setup.store.load_context_marks().await).is_empty());
    }

    #[tokio::test]
    async fn a_move_tocca_makes_takes_up_nothing_more() {
        let asked_at = ts("2026-12-14T09:30:00Z");
        let setup = setup("To Do", slack(&[(false, asked_at)])).await;
        let action = Action::TransitionTicket {
            key: key(),
            to_status: "QA".to_owned(),
        };
        assert_ok!(setup.service.perform_action(&action).await);
        let report = assert_ok!(setup.service.refresh_source(Source::Slack).await);
        assert_eq!(
            slack_status(&only_thread(&report.snapshot)),
            (Turn::New, None, true)
        );
        assert!(assert_ok!(setup.store.load_context_marks().await).is_empty());

        // After Start, only its own marks hold and a new ask still asks
        assert_ok!(setup.service.start(&ThreadId::for_ticket(&key())).await);
        *setup.slack.lock().expect("lock") = vec![slack(&[
            (false, asked_at),
            (false, ts("2026-12-14T10:30:00Z")),
        ])];
        let report = assert_ok!(setup.service.refresh_source(Source::Slack).await);
        assert_eq!(
            slack_status(&only_thread(&report.snapshot)),
            (Turn::New, None, true)
        );
    }

    #[test]
    fn a_ticket_moved_back_after_a_tocca_move_counts_its_next_move() {
        let fetched = |status: &str, at: &str| [ticket(status, ts(at))];
        let mut moves = TicketMoves::default();
        moves.begin(key());
        moves.finish(&key(), ts("2026-12-14T10:00:00Z"));

        // A search that has not caught up with the move keeps it Tocca's own
        let stale = moves.ended_by_tocca(&fetched("To Do", "2026-12-14T09:00:00Z"));
        assert_eq!(stale, Vec::<TicketKey>::new());
        let back = moves.ended_by_tocca(&fetched("To Do", "2026-12-14T10:05:00Z"));
        assert_eq!(back, [key()]);
        moves.observe(Vec::new(), &back, ts("2026-12-14T10:05:00Z"));

        let started = fetched("In Progress", "2026-12-14T10:10:00Z");
        let ended = moves.ended_by_tocca(&started);
        assert_eq!(ended, Vec::<TicketKey>::new());
        moves.observe(vec![key()], &ended, ts("2026-12-14T10:10:00Z"));
        assert_eq!(moves.take_seen().into_keys().collect::<Vec<_>>(), [key()]);
    }

    #[rstest]
    #[case::first_sight(None, false)]
    #[case::not_mine(Some("To Do"), true)]
    #[tokio::test]
    async fn a_started_ticket_without_a_known_move_takes_up_nothing(
        #[case] cached: Option<&str>,
        #[case] not_mine: bool,
    ) {
        let asked = slack(&[(false, ts("2026-12-14T09:30:00Z"))]);
        let setup = setup_with(cached, "In Progress", not_mine, asked).await;
        let report = assert_ok!(setup.service.refresh_source(Source::Jira).await);
        let thread = only_thread(&report.snapshot);
        assert_eq!(slack_status(&thread), (Turn::New, None, true));
        assert!(assert_ok!(setup.store.load_context_marks().await).is_empty());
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
                let mut statuses = snapshot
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
                    .collect::<Vec<_>>();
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
        let keys = marks.keys().collect::<Vec<_>>();
        assert_eq!(
            keys,
            [&ready.key()],
            "the merged row's status is dropped, not moved"
        );

        let restarted = assert_ok!(build(store).await);
        assert_eq!(statuses(&restarted.snapshot()), expected);
    }
}
