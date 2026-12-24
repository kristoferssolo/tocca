use crate::{
    domain::ThreadState,
    sync::{SyncServiceInner, state::InboxSnapshot},
};
use jiff::Timestamp;
use std::{
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{spawn, sync::watch, task, time};

/// Upper bound on a single sleep chunk so far-future snoozes stay well inside
/// Tokio's timer wheel range and never risk overflowing `Instant`.
const MAX_SNOOZE_SLEEP: Duration = Duration::from_hours(24);

/// Spawn the background task that rebuilds and publishes when the earliest
/// active snooze expires or wait reminder falls due.
///
/// The task holds only a [`Weak`] reference across `.await` points and exits
/// as soon as all [`crate::sync::SyncService`] handles are dropped.
pub(super) fn spawn_expiry_task(inner: &Arc<SyncServiceInner>) {
    let weak = Arc::downgrade(inner);
    let watch_rx = inner.watch_tx.subscribe();
    spawn(run_snooze_expiry(weak, watch_rx));
}

async fn run_snooze_expiry(
    service: Weak<SyncServiceInner>,
    mut watch_rx: watch::Receiver<Arc<InboxSnapshot>>,
) {
    loop {
        let earliest = earliest_snooze(&watch_rx.borrow_and_update());
        let Some(until) = earliest else {
            if watch_rx.changed().await.is_err() {
                break;
            }
            continue;
        };

        let wait = {
            let Some(inner) = service.upgrade() else {
                break;
            };
            let now = (inner.clock)();
            let Some(wait) = duration_until(now, until) else {
                let _ = inner.mutate_and_rebuild(|_| {});
                drop(inner);
                // Guard against a test clock that regresses between checks.
                if earliest_snooze(&watch_rx.borrow()) == Some(until) {
                    task::yield_now().await;
                }
                continue;
            };
            wait
        };

        tokio::select! {
            () = time::sleep(wait) => {
                let Some(inner) = service.upgrade() else {
                    break;
                };
                if (inner.clock)() >= until {
                    let _ = inner.mutate_and_rebuild(|_| {});
                }
            }
            changed = watch_rx.changed() => {
                if changed.is_err() {
                    break;
                }
            }
        }
    }
}

/// The earliest time a snooze ends or a wait's reminder falls due
fn earliest_snooze(snapshot: &InboxSnapshot) -> Option<Timestamp> {
    snapshot
        .threads
        .iter()
        .filter_map(|thread| match thread.state {
            ThreadState::Snoozed { until } => Some(until),
            ThreadState::Waiting => thread.waiting.and_then(|waiting| waiting.remind_at),
            ThreadState::Inbox | ThreadState::Todo | ThreadState::Settled { .. } => None,
        })
        .min()
}

fn duration_until(now: Timestamp, until: Timestamp) -> Option<Duration> {
    if until <= now {
        return None;
    }
    let remaining = until.duration_since(now);
    Some(
        Duration::try_from(remaining)
            .unwrap_or(MAX_SNOOZE_SLEEP)
            .min(MAX_SNOOZE_SLEEP),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{Context, Mark, StatusCategory, ThreadId, TicketKey},
        fixtures::builders,
        store::Source,
        sync::{
            InboxSubscription, SyncService,
            tests::{open_store, ts},
        },
    };
    use claims::{assert_ok, assert_some};
    use jiff::SignedDuration;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::TempDir;
    use tokio::time::Instant;

    const START: &str = "2026-12-11T10:00:00Z";

    fn ticket(key: &str, at: Timestamp) -> Context {
        let key = TicketKey::parse(key).expect("valid key");
        builders::ticket(
            &key,
            &format!("Handle {key}"),
            ("In Progress", StatusCategory::InProgress),
            at,
        )
    }

    fn thread_id(key: &str) -> ThreadId {
        ThreadId::for_ticket(&assert_some!(TicketKey::parse(key)))
    }

    fn virtual_clock(
        start_wall: Timestamp,
        calls: Arc<AtomicUsize>,
    ) -> impl Fn() -> Timestamp + Send + Sync + 'static {
        let start_instant = Instant::now();
        move || {
            calls.fetch_add(1, Ordering::SeqCst);
            let elapsed = SignedDuration::try_from(start_instant.elapsed())
                .expect("test elapsed fits SignedDuration");
            assert_ok!(start_wall.checked_add(elapsed))
        }
    }

    async fn settle_tasks() {
        for _ in 0..4 {
            task::yield_now().await;
        }
    }

    /// Run a real SQLite operation without Tokio auto-advancing pending timers
    /// while the runtime waits for sqlx's background worker thread.
    async fn without_auto_advance<T>(future: impl Future<Output = T>) -> T {
        time::resume();
        let output = future.await;
        time::pause();
        output
    }

    struct Setup {
        _dir: TempDir,
        service: SyncService,
        sub: InboxSubscription,
        clock_calls: Arc<AtomicUsize>,
    }

    async fn setup(keys: &[&str], marks: &[(&str, Mark)]) -> Setup {
        let (dir, store) = open_store().await;
        let start = ts(START);
        let tickets = keys
            .iter()
            .map(|key| ticket(key, start))
            .collect::<Vec<_>>();
        assert_ok!(
            store
                .save_sync_snapshot(Source::Jira, &tickets, start)
                .await
        );
        for &(key, mark) in marks {
            assert_ok!(store.set_mark(&thread_id(key), mark).await);
        }
        let clock_calls = Arc::new(AtomicUsize::new(0));
        let service = assert_ok!(
            SyncService::builder(store)
                .with_clock(virtual_clock(start, Arc::clone(&clock_calls)))
                .build()
                .await
        );
        let sub = service.subscribe();
        Setup {
            _dir: dir,
            service,
            sub,
            clock_calls,
        }
    }

    #[tokio::test]
    async fn expires_snooze_without_configured_sources_or_busy_polling() {
        let until = ts("2026-12-11T11:00:00Z");
        let id = thread_id("OPS-1");
        let mut s = setup(&["OPS-1"], &[]).await;
        assert_eq!(s.service.configured_sources(), []);

        time::pause();
        let snoozed = assert_ok!(without_auto_advance(s.service.snooze(&id, until)).await);
        assert_eq!(snoozed.threads[0].state, ThreadState::Snoozed { until });
        assert_eq!(assert_some!(s.sub.next_change().await).revision, 1);
        settle_tasks().await;

        let calls_after_schedule = s.clock_calls.load(Ordering::SeqCst);

        // One second before expiry: still snoozed and zero extra clock polls.
        time::advance(Duration::from_secs(3598)).await;
        settle_tasks().await;
        assert!(!s.sub.has_changed());
        assert_eq!(
            s.service.snapshot().threads[0].state,
            ThreadState::Snoozed { until }
        );
        assert_eq!(s.clock_calls.load(Ordering::SeqCst), calls_after_schedule);

        // At the expiry instant: rebuilt and published back to the inbox.
        time::advance(Duration::from_secs(2)).await;
        let expired = assert_some!(s.sub.next_change().await);
        assert_eq!(expired.revision, 2);
        assert_eq!(expired.threads[0].state, ThreadState::Inbox);

        // Advancing much further triggers no further wakeups or rebuilds.
        settle_tasks().await;
        let calls_after_expiry = s.clock_calls.load(Ordering::SeqCst);
        time::advance(Duration::from_hours(4)).await;
        settle_tasks().await;
        assert!(!s.sub.has_changed());
        assert_eq!(s.clock_calls.load(Ordering::SeqCst), calls_after_expiry);
    }

    #[tokio::test]
    async fn a_wait_reminder_brings_the_item_back_when_due() {
        let remind_at = ts("2026-12-11T11:00:00Z");
        let id = thread_id("OPS-1");
        let mut s = setup(&["OPS-1"], &[]).await;

        time::pause();
        let waited = assert_ok!(without_auto_advance(s.service.wait(&id, Some(remind_at))).await);
        assert_eq!(waited.threads[0].state, ThreadState::Waiting);
        assert_eq!(assert_some!(s.sub.next_change().await).revision, 1);
        settle_tasks().await;

        time::advance(Duration::from_secs(3598)).await;
        settle_tasks().await;
        assert!(!s.sub.has_changed());

        time::advance(Duration::from_secs(2)).await;
        let due = assert_some!(s.sub.next_change().await);
        assert_eq!(due.revision, 2);
        assert_eq!(due.threads[0].state, ThreadState::Inbox);
        assert_some!(due.threads[0].waiting);

        settle_tasks().await;
        time::advance(Duration::from_hours(4)).await;
        settle_tasks().await;
        assert!(!s.sub.has_changed());
    }

    #[tokio::test]
    async fn extending_snooze_pushes_expiry_out_and_shared_deadlines_expire_together() {
        let (id_a, id_b) = (thread_id("OPS-20"), thread_id("OPS-21"));
        let mut s = setup(&["OPS-20", "OPS-21"], &[]).await;

        time::pause();
        let initial_until = ts("2026-12-11T10:05:00Z");
        let extended_until = ts("2026-12-11T10:15:00Z");

        assert_ok!(without_auto_advance(s.service.snooze(&id_a, initial_until)).await);
        assert_some!(s.sub.next_change().await);
        settle_tasks().await;

        assert_ok!(without_auto_advance(s.service.snooze(&id_a, extended_until)).await);
        assert_some!(s.sub.next_change().await);
        assert_ok!(without_auto_advance(s.service.snooze(&id_b, extended_until)).await);
        let before_expiry = assert_some!(s.sub.next_change().await);
        settle_tasks().await;

        time::advance(Duration::from_mins(10)).await;
        settle_tasks().await;
        assert!(!s.sub.has_changed());

        time::advance(Duration::from_mins(5)).await;
        let expired = assert_some!(s.sub.next_change().await);
        assert_eq!(expired.revision, before_expiry.revision.saturating_add(1));
        assert!(
            expired
                .threads
                .iter()
                .all(|thread| thread.state == ThreadState::Inbox)
        );
    }

    #[tokio::test]
    async fn reschedules_for_earlier_snooze_and_cancels_when_cleared() {
        let (id_a, id_b, id_c) = (
            thread_id("OPS-10"),
            thread_id("OPS-11"),
            thread_id("OPS-12"),
        );
        let mut s = setup(&["OPS-10", "OPS-11", "OPS-12"], &[]).await;

        time::pause();
        let until_a = ts("2026-12-11T10:10:00Z");
        let until_b = ts("2026-12-11T10:03:00Z");
        let until_c = ts("2026-12-11T10:20:00Z");

        assert_ok!(without_auto_advance(s.service.snooze(&id_a, until_a)).await);
        assert_some!(s.sub.next_change().await);
        settle_tasks().await;

        time::advance(Duration::from_mins(1)).await;
        assert_ok!(without_auto_advance(s.service.snooze(&id_b, until_b)).await);
        assert_some!(s.sub.next_change().await);
        assert_ok!(without_auto_advance(s.service.snooze(&id_c, until_c)).await);
        assert_some!(s.sub.next_change().await);
        settle_tasks().await;

        time::advance(Duration::from_mins(2)).await;
        let snap = assert_some!(s.sub.next_change().await);
        assert_eq!(
            snap.threads.iter().find(|t| t.id == id_b).map(|t| t.state),
            Some(ThreadState::Inbox)
        );
        assert_eq!(
            snap.threads.iter().find(|t| t.id == id_a).map(|t| t.state),
            Some(ThreadState::Snoozed { until: until_a })
        );

        assert_ok!(without_auto_advance(s.service.clear_mark(&id_c)).await);
        assert_some!(s.sub.next_change().await);
        settle_tasks().await;

        time::advance(Duration::from_mins(7)).await;
        let snap = assert_some!(s.sub.next_change().await);
        assert_eq!(
            snap.threads.iter().find(|t| t.id == id_a).map(|t| t.state),
            Some(ThreadState::Inbox)
        );
        assert_eq!(
            snap.threads.iter().find(|t| t.id == id_c).map(|t| t.state),
            Some(ThreadState::Inbox)
        );

        settle_tasks().await;
        let calls_done = s.clock_calls.load(Ordering::SeqCst);
        time::advance(Duration::from_mins(20)).await;
        settle_tasks().await;
        assert!(!s.sub.has_changed());
        assert_eq!(s.clock_calls.load(Ordering::SeqCst), calls_done);
    }

    #[tokio::test]
    async fn expires_snooze_loaded_from_store_at_startup_and_over_24h_horizon() {
        let until = ts("2026-12-13T10:00:00Z"); // 48h away (crosses MAX_SNOOZE_SLEEP)
        let mut s = setup(&["OPS-99"], &[("OPS-99", Mark::Snoozed { until })]).await;
        assert_eq!(
            s.sub.current().threads[0].state,
            ThreadState::Snoozed { until }
        );

        time::pause();
        settle_tasks().await;

        time::advance(Duration::from_hours(24)).await;
        settle_tasks().await;
        assert!(!s.sub.has_changed());

        time::advance(Duration::from_hours(24)).await;
        let expired = assert_some!(s.sub.next_change().await);
        assert_eq!(expired.revision, 1);
        assert_eq!(expired.threads[0].state, ThreadState::Inbox);
    }

    #[tokio::test]
    async fn dropping_service_terminates_expiry_task() {
        let until = ts("2026-12-11T11:00:00Z");
        let s = setup(&["OPS-5"], &[("OPS-5", Mark::Snoozed { until })]).await;
        time::pause();
        settle_tasks().await;
        let calls_before_drop = s.clock_calls.load(Ordering::SeqCst);

        drop(s.service);
        settle_tasks().await;
        time::advance(Duration::from_hours(2)).await;
        settle_tasks().await;
        assert_eq!(s.clock_calls.load(Ordering::SeqCst), calls_before_drop);
    }
}
