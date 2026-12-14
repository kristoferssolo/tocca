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
        domain::{
            Context, Discussion, Mark, Relations, StatusCategory, ThreadId, Ticket, TicketKey,
        },
        store::{Source, Store},
        sync::SyncService,
    };
    use claims::{assert_ok, assert_some};
    use jiff::SignedDuration;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::tempdir;
    use tokio::time::Instant;

    fn ts(raw: &str) -> Timestamp {
        assert_ok!(raw.parse())
    }

    fn ticket(key: &str, at: Timestamp) -> Context {
        Context::Ticket(Ticket {
            key: TicketKey::parse(key).expect("valid key"),
            summary: format!("Handle {key}"),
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

    #[tokio::test]
    async fn expires_snooze_without_configured_sources_or_busy_polling() {
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let start = ts("2026-12-11T10:00:00Z");
        let until = ts("2026-12-11T11:00:00Z");
        let key = assert_some!(TicketKey::parse("OPS-1"));
        let thread_id = ThreadId::for_ticket(&key);

        assert_ok!(
            store
                .save_sync_snapshot(Source::Jira, &[ticket("OPS-1", start)], start)
                .await
        );

        let clock_calls = Arc::new(AtomicUsize::new(0));
        let service = assert_ok!(
            SyncService::builder(store)
                .with_clock(virtual_clock(start, Arc::clone(&clock_calls)))
                .build()
                .await
        );
        assert_eq!(service.configured_sources(), []);
        let mut sub = service.subscribe();
        assert_eq!(sub.current().revision, 0);

        time::pause();
        let snoozed = assert_ok!(without_auto_advance(service.snooze(&thread_id, until)).await);
        assert_eq!(snoozed.threads[0].state, ThreadState::Snoozed { until });
        assert_eq!(assert_some!(sub.next_change().await).revision, 1);
        settle_tasks().await;

        let calls_after_schedule = clock_calls.load(Ordering::SeqCst);

        // One second before expiry: still snoozed and zero extra clock polls.
        time::advance(Duration::from_secs(3598)).await;
        settle_tasks().await;
        assert!(!sub.has_changed());
        assert_eq!(
            service.snapshot().threads[0].state,
            ThreadState::Snoozed { until }
        );
        assert_eq!(clock_calls.load(Ordering::SeqCst), calls_after_schedule);

        // At the expiry instant: rebuilt and published back to the inbox.
        time::advance(Duration::from_secs(2)).await;
        let expired = assert_some!(sub.next_change().await);
        assert_eq!(expired.revision, 2);
        assert_eq!(expired.threads[0].state, ThreadState::Inbox);

        // Advancing much further triggers no further wakeups or rebuilds.
        settle_tasks().await;
        let calls_after_expiry = clock_calls.load(Ordering::SeqCst);
        time::advance(Duration::from_hours(4)).await;
        settle_tasks().await;
        assert!(!sub.has_changed());
        assert_eq!(clock_calls.load(Ordering::SeqCst), calls_after_expiry);
    }

    #[tokio::test]
    async fn a_wait_reminder_brings_the_item_back_when_due() {
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let start = ts("2026-12-11T10:00:00Z");
        let remind_at = ts("2026-12-11T11:00:00Z");
        let thread_id = ThreadId::for_ticket(&assert_some!(TicketKey::parse("OPS-1")));
        assert_ok!(
            store
                .save_sync_snapshot(Source::Jira, &[ticket("OPS-1", start)], start)
                .await
        );
        let service = assert_ok!(
            SyncService::builder(store)
                .with_clock(virtual_clock(start, Arc::new(AtomicUsize::new(0))))
                .build()
                .await
        );
        let mut sub = service.subscribe();

        time::pause();
        let waited =
            assert_ok!(without_auto_advance(service.wait(&thread_id, Some(remind_at))).await);
        assert_eq!(waited.threads[0].state, ThreadState::Waiting);
        assert_eq!(assert_some!(sub.next_change().await).revision, 1);
        settle_tasks().await;

        time::advance(Duration::from_secs(3598)).await;
        settle_tasks().await;
        assert!(!sub.has_changed());

        time::advance(Duration::from_secs(2)).await;
        let due = assert_some!(sub.next_change().await);
        assert_eq!(due.revision, 2);
        assert_eq!(due.threads[0].state, ThreadState::Inbox);
        assert_some!(due.threads[0].waiting);

        // A due reminder schedules nothing more.
        settle_tasks().await;
        time::advance(Duration::from_hours(4)).await;
        settle_tasks().await;
        assert!(!sub.has_changed());
    }

    #[tokio::test]
    async fn extending_snooze_pushes_expiry_out_and_shared_deadlines_expire_together() {
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let start = ts("2026-12-11T10:00:00Z");
        let id_a = ThreadId::for_ticket(&assert_some!(TicketKey::parse("OPS-20")));
        let id_b = ThreadId::for_ticket(&assert_some!(TicketKey::parse("OPS-21")));

        assert_ok!(
            store
                .save_sync_snapshot(
                    Source::Jira,
                    &[ticket("OPS-20", start), ticket("OPS-21", start)],
                    start,
                )
                .await
        );

        let clock_calls = Arc::new(AtomicUsize::new(0));
        let service = assert_ok!(
            SyncService::builder(store)
                .with_clock(virtual_clock(start, Arc::clone(&clock_calls)))
                .build()
                .await
        );
        let mut sub = service.subscribe();
        assert_eq!(sub.current().revision, 0);

        time::pause();
        let initial_until = ts("2026-12-11T10:05:00Z");
        let extended_until = ts("2026-12-11T10:15:00Z");

        assert_ok!(without_auto_advance(service.snooze(&id_a, initial_until)).await);
        assert_some!(sub.next_change().await);
        settle_tasks().await;

        // Extend A and snooze B to the same later deadline.
        assert_ok!(without_auto_advance(service.snooze(&id_a, extended_until)).await);
        assert_some!(sub.next_change().await);
        assert_ok!(without_auto_advance(service.snooze(&id_b, extended_until)).await);
        let before_expiry = assert_some!(sub.next_change().await);
        settle_tasks().await;

        // Passing the original 10:05 deadline does not wake A.
        time::advance(Duration::from_mins(10)).await;
        settle_tasks().await;
        assert!(!sub.has_changed());

        // Reaching 10:15 expires both A and B in a single revision.
        time::advance(Duration::from_mins(5)).await;
        let expired = assert_some!(sub.next_change().await);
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
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let start = ts("2026-12-11T10:00:00Z");
        let id_a = ThreadId::for_ticket(&assert_some!(TicketKey::parse("OPS-10")));
        let id_b = ThreadId::for_ticket(&assert_some!(TicketKey::parse("OPS-11")));
        let id_c = ThreadId::for_ticket(&assert_some!(TicketKey::parse("OPS-12")));

        assert_ok!(
            store
                .save_sync_snapshot(
                    Source::Jira,
                    &[
                        ticket("OPS-10", start),
                        ticket("OPS-11", start),
                        ticket("OPS-12", start),
                    ],
                    start,
                )
                .await
        );

        let clock_calls = Arc::new(AtomicUsize::new(0));
        let service = assert_ok!(
            SyncService::builder(store)
                .with_clock(virtual_clock(start, Arc::clone(&clock_calls)))
                .build()
                .await
        );
        let mut sub = service.subscribe();
        assert_eq!(sub.current().revision, 0);

        time::pause();

        // Snooze A for 10 minutes, then snooze B earlier (3 minutes) and C later (20 minutes).
        let until_a = ts("2026-12-11T10:10:00Z");
        let until_b = ts("2026-12-11T10:03:00Z");
        let until_c = ts("2026-12-11T10:20:00Z");

        assert_ok!(without_auto_advance(service.snooze(&id_a, until_a)).await);
        assert_some!(sub.next_change().await);
        settle_tasks().await;

        time::advance(Duration::from_mins(1)).await;
        assert_ok!(without_auto_advance(service.snooze(&id_b, until_b)).await);
        assert_some!(sub.next_change().await);
        assert_ok!(without_auto_advance(service.snooze(&id_c, until_c)).await);
        assert_some!(sub.next_change().await);
        settle_tasks().await;

        // 2 minutes later (10:03:00Z): B expires while A and C remain snoozed.
        time::advance(Duration::from_mins(2)).await;
        let snap = assert_some!(sub.next_change().await);
        assert_eq!(
            snap.threads.iter().find(|t| t.id == id_b).map(|t| t.state),
            Some(ThreadState::Inbox)
        );
        assert_eq!(
            snap.threads.iter().find(|t| t.id == id_a).map(|t| t.state),
            Some(ThreadState::Snoozed { until: until_a })
        );

        // Clear C's mark and advance to 10:10:00Z: A expires and no snoozes remain.
        assert_ok!(without_auto_advance(service.clear_mark(&id_c)).await);
        assert_some!(sub.next_change().await);
        settle_tasks().await;

        time::advance(Duration::from_mins(7)).await;
        let snap = assert_some!(sub.next_change().await);
        assert_eq!(
            snap.threads.iter().find(|t| t.id == id_a).map(|t| t.state),
            Some(ThreadState::Inbox)
        );
        assert_eq!(
            snap.threads.iter().find(|t| t.id == id_c).map(|t| t.state),
            Some(ThreadState::Inbox)
        );

        // Passing C's original snooze time produces no extra rebuilds.
        settle_tasks().await;
        let calls_done = clock_calls.load(Ordering::SeqCst);
        time::advance(Duration::from_mins(20)).await;
        settle_tasks().await;
        assert!(!sub.has_changed());
        assert_eq!(clock_calls.load(Ordering::SeqCst), calls_done);
    }

    #[tokio::test]
    async fn expires_snooze_loaded_from_store_at_startup_and_over_24h_horizon() {
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let start = ts("2026-12-11T10:00:00Z");
        let until = ts("2026-12-13T10:00:00Z"); // 48h away (crosses MAX_SNOOZE_SLEEP)
        let id = ThreadId::for_ticket(&assert_some!(TicketKey::parse("OPS-99")));

        assert_ok!(
            store
                .save_sync_snapshot(Source::Jira, &[ticket("OPS-99", start)], start)
                .await
        );
        assert_ok!(store.set_mark(&id, Mark::Snoozed { until }).await);

        let clock_calls = Arc::new(AtomicUsize::new(0));
        let service = assert_ok!(
            SyncService::builder(store)
                .with_clock(virtual_clock(start, Arc::clone(&clock_calls)))
                .build()
                .await
        );
        let mut sub = service.subscribe();
        assert_eq!(
            sub.current().threads[0].state,
            ThreadState::Snoozed { until }
        );

        time::pause();
        settle_tasks().await;

        // Crossing the 24h sleep chunk does not publish prematurely.
        time::advance(Duration::from_hours(24)).await;
        settle_tasks().await;
        assert!(!sub.has_changed());

        // Reaching 48h expires the startup snooze and publishes revision 1.
        time::advance(Duration::from_hours(24)).await;
        let expired = assert_some!(sub.next_change().await);
        assert_eq!(expired.revision, 1);
        assert_eq!(expired.threads[0].state, ThreadState::Inbox);
    }

    #[tokio::test]
    async fn dropping_service_terminates_expiry_task() {
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let start = ts("2026-12-11T10:00:00Z");
        let until = ts("2026-12-11T11:00:00Z");
        let id = ThreadId::for_ticket(&assert_some!(TicketKey::parse("OPS-5")));

        assert_ok!(
            store
                .save_sync_snapshot(Source::Jira, &[ticket("OPS-5", start)], start)
                .await
        );
        assert_ok!(store.set_mark(&id, Mark::Snoozed { until }).await);

        let clock_calls = Arc::new(AtomicUsize::new(0));
        let service = assert_ok!(
            SyncService::builder(store)
                .with_clock(virtual_clock(start, Arc::clone(&clock_calls)))
                .build()
                .await
        );
        time::pause();
        settle_tasks().await;
        let calls_before_drop = clock_calls.load(Ordering::SeqCst);

        drop(service);
        settle_tasks().await;
        time::advance(Duration::from_hours(2)).await;
        settle_tasks().await;
        assert_eq!(clock_calls.load(Ordering::SeqCst), calls_before_drop);
    }
}
