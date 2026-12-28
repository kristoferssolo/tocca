use crate::{
    store::Source,
    sync::{RefreshReport, SourceOutcome, SyncError, SyncService},
};
use dioxus::logger::tracing::{debug, info, warn};
use std::{collections::BTreeMap, time::Duration};
use tokio::{
    spawn,
    sync::watch,
    task::JoinHandle,
    time::{self, Instant},
};

/// Schedule and backoff configuration for background polling
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PollConfig {
    /// Normal wait between refreshes when a source succeeded
    pub interval: Duration,
    /// First retry delay after an error when the source provides no retry hint
    pub initial_backoff: Duration,
    /// Upper cap on exponential backoff (explicit `retry_after` hints still apply)
    pub max_backoff: Duration,
    /// Whether to run an initial refresh immediately when polling starts
    pub refresh_immediately: bool,
}

impl PollConfig {
    /// Build a polling configuration from the healthy refresh `interval`
    ///
    /// Defaults `initial_backoff` to `2 * interval`, `max_backoff` to
    /// `16 * interval`, and `refresh_immediately` to `true`.
    #[must_use]
    pub const fn new(interval: Duration) -> Self {
        Self {
            interval,
            initial_backoff: interval.saturating_mul(2),
            max_backoff: interval.saturating_mul(16),
            refresh_immediately: true,
        }
    }

    /// Override the initial backoff delay used after the first error
    #[must_use]
    pub const fn with_initial_backoff(mut self, initial_backoff: Duration) -> Self {
        self.initial_backoff = initial_backoff;
        self
    }

    /// Override the exponential backoff cap
    #[must_use]
    pub const fn with_max_backoff(mut self, max_backoff: Duration) -> Self {
        self.max_backoff = max_backoff;
        self
    }

    /// Control whether the loop refreshes immediately or waits one interval first
    #[must_use]
    pub const fn with_refresh_immediately(mut self, refresh_immediately: bool) -> Self {
        self.refresh_immediately = refresh_immediately;
        self
    }
}

/// Handle controlling a running background polling task
///
/// Dropping the handle signals the poller to exit. Call [`PollHandle::stop`]
/// to wait for the task to finish cleanly.
#[derive(Debug)]
pub struct PollHandle {
    shutdown: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}

impl PollHandle {
    /// Stop the background poller and await its clean shutdown
    pub async fn stop(mut self) {
        let _ = self.shutdown.send(true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for PollHandle {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
    }
}

struct SourceSchedule {
    consecutive_failures: u32,
    next_due: Instant,
}

impl SourceSchedule {
    /// Schedules the next poll one interval after `finished_at`, logging a
    /// recovery when `source` had been failing
    fn succeeded(&mut self, source: Source, config: PollConfig, finished_at: Instant) {
        if self.consecutive_failures > 0 {
            info!(
                source = %source,
                failures = self.consecutive_failures,
                "Source recovered"
            );
        }
        self.consecutive_failures = 0;
        self.next_due = add_duration(finished_at, config.interval);
    }

    /// Schedules a retry after one more failure and returns how long it waits
    fn failed(
        &mut self,
        config: PollConfig,
        retry_after: Option<Duration>,
        finished_at: Instant,
    ) -> Duration {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        let delay = next_error_delay(config, self.consecutive_failures, retry_after);
        self.next_due = add_duration(finished_at, delay);
        delay
    }
}

impl SyncService {
    /// Spawn a background polling loop that refreshes sources on `config.interval`
    ///
    /// Each source backs off exponentially after errors and honors any
    /// `retry_after` hint carried by [`crate::sync::SourceError`], so one
    /// rate-limited source does not delay healthy sources. Stop the loop with
    /// [`PollHandle::stop`].
    #[must_use]
    pub fn start_polling(&self, config: PollConfig) -> PollHandle {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let service = self.clone();
        let task = spawn(run_poll_loop(service, config, shutdown_rx));
        PollHandle {
            shutdown: shutdown_tx,
            task: Some(task),
        }
    }
}

async fn run_poll_loop(
    service: SyncService,
    config: PollConfig,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let now = Instant::now();
    let initial_due = if config.refresh_immediately {
        now
    } else {
        add_duration(now, config.interval)
    };

    let mut schedules = service
        .configured_sources()
        .into_iter()
        .map(|source| {
            (
                source,
                SourceSchedule {
                    consecutive_failures: 0,
                    next_due: initial_due,
                },
            )
        })
        .collect::<BTreeMap<_, _>>();

    if schedules.is_empty() {
        info!("No source is set up; nothing to poll");
        while !*shutdown_rx.borrow() {
            if shutdown_rx.changed().await.is_err() {
                break;
            }
        }
        return;
    }
    info!(
        sources = ?schedules.keys().collect::<Vec<_>>(),
        interval_s = config.interval.as_secs(),
        "Polling started"
    );

    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        let Some(earliest) = schedules.values().map(|schedule| schedule.next_due).min() else {
            break;
        };

        let now = Instant::now();
        if earliest > now {
            let wait = earliest.saturating_duration_since(now);
            tokio::select! {
                () = time::sleep(wait) => {}
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
            }
            continue;
        }

        let due = schedules
            .iter()
            .filter_map(|(&source, schedule)| (schedule.next_due <= now).then_some(source))
            .collect::<Vec<_>>();

        let result = if due.len() == schedules.len() {
            service.refresh().await
        } else {
            service.refresh_sources(&due).await
        };

        reschedule(&mut schedules, &due, result, config, Instant::now());
    }
    debug!("Polling stopped");
}

/// Schedules the next poll of each `due` source from how its refresh, which
/// finished at `finished_at`, went
fn reschedule(
    schedules: &mut BTreeMap<Source, SourceSchedule>,
    due: &[Source],
    result: Result<RefreshReport, SyncError>,
    config: PollConfig,
    finished_at: Instant,
) {
    let report = match result {
        Ok(report) => report,
        Err(error) => {
            for source in due {
                if let Some(schedule) = schedules.get_mut(source) {
                    let delay = schedule.failed(config, None, finished_at);
                    warn!(
                        source = %source,
                        failure = %error.failure_kind(),
                        failures = schedule.consecutive_failures,
                        retry_in_s = delay.as_secs(),
                        "Refresh failed; backing off source"
                    );
                }
            }
            return;
        }
    };
    for (source, outcome) in report.outcomes {
        let Some(schedule) = schedules.get_mut(&source) else {
            continue;
        };
        match outcome {
            SourceOutcome::Succeeded { .. } => schedule.succeeded(source, config, finished_at),
            SourceOutcome::Failed { retry_after, .. } => {
                let delay = schedule.failed(config, retry_after, finished_at);
                info!(
                    source = %source,
                    failures = schedule.consecutive_failures,
                    retry_in_s = delay.as_secs(),
                    "Backing off source"
                );
            }
        }
    }
}

fn next_error_delay(
    config: PollConfig,
    consecutive_failures: u32,
    retry_after: Option<Duration>,
) -> Duration {
    let shift = consecutive_failures.saturating_sub(1).min(30);
    let multiplier = 1_u32.checked_shl(shift).unwrap_or(u32::MAX);
    let max = config.max_backoff.max(config.initial_backoff);
    let backoff = config.initial_backoff.saturating_mul(multiplier).min(max);
    retry_after.map_or(backoff, |hint| backoff.max(hint))
}

fn add_duration(instant: Instant, duration: Duration) -> Instant {
    instant.checked_add(duration).unwrap_or(instant)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        store::{Source, Store},
        sync::{
            ContextSource, SourceError, SourceFetch, SourceFuture,
            tests::{subscribe, without_auto_advance},
        },
    };
    use claims::{assert_ok, assert_some};
    use jiff::Timestamp;
    use rstest::rstest;
    use std::{
        collections::VecDeque,
        future::{Future, ready},
        sync::{
            Arc, Mutex,
            atomic::{AtomicI64, AtomicUsize, Ordering},
        },
    };
    use tempfile::{TempDir, tempdir};
    use tokio::task;

    struct ScriptedSource {
        source: Source,
        calls: Arc<AtomicUsize>,
        responses: Mutex<VecDeque<Result<SourceFetch, SourceError>>>,
    }

    impl ContextSource for ScriptedSource {
        fn source(&self) -> Source {
            self.source
        }

        fn fetch(&self) -> SourceFuture<'_, SourceFetch> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let next = self
                .responses
                .lock()
                .expect("lock")
                .pop_front()
                .unwrap_or_else(|| Ok(SourceFetch::default()));
            Box::pin(ready(next))
        }
    }

    async fn temp_store() -> (TempDir, Store) {
        let dir = assert_ok!(tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        (dir, store)
    }

    fn ticking_clock(start_sec: i64) -> impl Fn() -> Timestamp + Send + Sync + 'static {
        let counter = AtomicI64::new(start_sec);
        move || {
            let sec = counter.fetch_add(1, Ordering::SeqCst);
            assert_ok!(Timestamp::from_second(sec))
        }
    }

    async fn park_poller() {
        for _ in 0..4 {
            task::yield_now().await;
        }
    }

    #[rstest]
    #[case::second_failure(2, None, Duration::from_secs(240))]
    #[case::fourth_failure_stays_capped(4, None, Duration::from_secs(480))]
    #[case::retry_after_honored_above_cap(
        1,
        Some(Duration::from_secs(600)),
        Duration::from_secs(600)
    )]
    #[case::shorter_retry_after_keeps_backoff(
        2,
        Some(Duration::from_secs(30)),
        Duration::from_secs(240)
    )]
    fn computes_exponential_backoff_and_retry_hints(
        #[case] failures: u32,
        #[case] retry_after: Option<Duration>,
        #[case] expected: Duration,
    ) {
        let config = PollConfig::new(Duration::from_secs(60))
            .with_initial_backoff(Duration::from_secs(120))
            .with_max_backoff(Duration::from_secs(480));
        assert_eq!(next_error_delay(config, failures, retry_after), expected);
    }

    #[tokio::test]
    async fn backs_off_on_errors_honors_retry_after_and_resets_after_success() {
        let (_guard, logs) = crate::logging::capture();
        let (_dir, store) = temp_store().await;
        let calls = Arc::new(AtomicUsize::new(0));

        let responses = VecDeque::from([
            Err(SourceError::new("503 unavailable")),
            Err(SourceError::rate_limited(
                "429 too many requests",
                Some(Duration::from_secs(300)),
            )),
            Ok(SourceFetch::default()),
            Ok(SourceFetch::default()),
        ]);

        let service = assert_ok!(
            SyncService::builder(store)
                .with_clock(ticking_clock(1_765_447_200))
                .with_source(ScriptedSource {
                    source: Source::Jira,
                    calls: Arc::clone(&calls),
                    responses: Mutex::new(responses),
                })
                .build()
                .await
        );
        let mut sub = subscribe(&service);
        assert_eq!(service.snapshot().revision, 0);

        time::pause();

        let config = PollConfig::new(Duration::from_secs(60))
            .with_initial_backoff(Duration::from_secs(120))
            .with_max_backoff(Duration::from_secs(480))
            .with_refresh_immediately(true);
        let handle = service.start_polling(config);

        // Immediate first refresh fails -> backoff is 120s.
        assert_some!(without_auto_advance(sub.next_change()).await);
        park_poller().await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        time::advance(Duration::from_secs(119)).await;
        park_poller().await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Timers round up to the next millisecond. At 120s, second refresh runs and fails with retry_after=300s (beats 240s backoff).
        time::advance(Duration::from_millis(1_001)).await;
        assert_some!(without_auto_advance(sub.next_change()).await);
        park_poller().await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        time::advance(Duration::from_secs(299)).await;
        park_poller().await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // At +300s, third refresh succeeds -> resets to normal 60s interval.
        time::advance(Duration::from_millis(1_001)).await;
        assert_some!(without_auto_advance(sub.next_change()).await);
        park_poller().await;
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        time::advance(Duration::from_secs(59)).await;
        park_poller().await;
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        time::advance(Duration::from_millis(1_001)).await;
        assert_some!(without_auto_advance(sub.next_change()).await);
        park_poller().await;
        assert_eq!(calls.load(Ordering::SeqCst), 4);

        handle.stop().await;

        // After clean stop, advancing the clock triggers no further refreshes.
        time::advance(Duration::from_secs(600)).await;
        park_poller().await;
        assert_eq!(calls.load(Ordering::SeqCst), 4);

        let failed = logs.lines_with("Source sync failed");
        assert_eq!(failed.len(), 2, "{}", logs.text());
        assert!(
            failed[0].contains("source=jira failure=other"),
            "{}",
            failed[0]
        );
        assert!(
            failed[1].contains("failure=rate_limited") && failed[1].contains("retry_after_s=300"),
            "{}",
            failed[1]
        );
        let backoffs = logs.lines_with("Backing off source");
        assert_eq!(backoffs.len(), 2, "{}", logs.text());
        assert!(
            backoffs[0].contains("failures=1 retry_in_s=120"),
            "{}",
            backoffs[0]
        );
        assert!(
            backoffs[1].contains("failures=2 retry_in_s=300"),
            "{}",
            backoffs[1]
        );
        // Above debug, successful polls add nothing once the source recovers.
        // A slow save is logged by real time, which a busy machine can exceed.
        let shown = logs
            .text()
            .lines()
            .filter(|line| !line.contains("DEBUG") && !line.contains("Saving a refresh was slow"))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        assert_eq!(shown.len(), 6, "{shown:#?}");
        assert!(
            shown[5].contains("Source recovered source=jira failures=2"),
            "{shown:#?}"
        );
        assert!(!logs.text().contains("503 unavailable"), "{}", logs.text());
    }

    #[tokio::test]
    async fn rate_limited_source_backs_off_without_delaying_healthy_sources() {
        let (_dir, store) = temp_store().await;
        let jira_calls = Arc::new(AtomicUsize::new(0));
        let github_calls = Arc::new(AtomicUsize::new(0));

        let service = assert_ok!(
            SyncService::builder(store)
                .with_clock(ticking_clock(1_765_447_200))
                .with_source(ScriptedSource {
                    source: Source::Jira,
                    calls: Arc::clone(&jira_calls),
                    responses: Mutex::new(VecDeque::from([
                        Err(SourceError::rate_limited(
                            "429",
                            Some(Duration::from_secs(180)),
                        )),
                        Ok(SourceFetch::default()),
                    ])),
                })
                .with_source(ScriptedSource {
                    source: Source::GitHub,
                    calls: Arc::clone(&github_calls),
                    responses: Mutex::new(VecDeque::new()),
                })
                .build()
                .await
        );
        let mut sub = subscribe(&service);
        assert_eq!(service.snapshot().revision, 0);

        time::pause();

        let handle = service.start_polling(
            PollConfig::new(Duration::from_secs(60))
                .with_initial_backoff(Duration::from_secs(120))
                .with_refresh_immediately(true),
        );

        assert_some!(without_auto_advance(sub.next_change()).await);
        park_poller().await;
        assert_eq!(jira_calls.load(Ordering::SeqCst), 1);
        assert_eq!(github_calls.load(Ordering::SeqCst), 1);

        // At 60s and 120s, GitHub refreshes while Jira waits for its 180s retry_after.
        time::advance(Duration::from_millis(60_001)).await;
        assert_some!(without_auto_advance(sub.next_change()).await);
        park_poller().await;
        assert_eq!(jira_calls.load(Ordering::SeqCst), 1);
        assert_eq!(github_calls.load(Ordering::SeqCst), 2);

        time::advance(Duration::from_millis(60_001)).await;
        assert_some!(without_auto_advance(sub.next_change()).await);
        park_poller().await;
        assert_eq!(jira_calls.load(Ordering::SeqCst), 1);
        assert_eq!(github_calls.load(Ordering::SeqCst), 3);

        // At 180s, Jira is due again alongside GitHub.
        time::advance(Duration::from_millis(60_001)).await;
        assert_some!(without_auto_advance(sub.next_change()).await);
        park_poller().await;
        assert_eq!(jira_calls.load(Ordering::SeqCst), 2);
        assert_eq!(github_calls.load(Ordering::SeqCst), 4);

        handle.stop().await;
    }
}
