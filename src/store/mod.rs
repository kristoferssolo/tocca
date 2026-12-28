//! Local `SQLite` storage for marks, waits, notes, cached source contexts, shared pull
//! requests, automatic ticket transition attempts, and sync state.

mod auto_transitions;
mod context_marks;
mod contexts;
mod error;
mod marks;
mod notes;
mod placements;
mod reads;
mod shared_prs;
mod snapshot;
mod standup;
mod sync_state;
mod time;
mod waits;

#[cfg(test)]
use crate::store::snapshot::StartupSnapshot;
pub use crate::{
    domain::Source,
    store::{
        error::{Result, StoreError},
        snapshot::SourceSyncWrite,
        standup::{HeldStandup, StandupReport},
        sync_state::SyncState,
    },
};
#[cfg(test)]
use claims::assert_ok;
#[cfg(test)]
use jiff::Timestamp;
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};
#[cfg(test)]
use std::path::PathBuf;
use std::{path::Path, time::Duration};
#[cfg(test)]
use tempfile::{TempDir, tempdir};
use tokio::fs;

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const FILE_POOL_MAX_CONNECTIONS: u32 = 4;
const CACHE_SIZE_KIB: &str = "-16000";
const MMAP_SIZE_BYTES: &str = "67108864";

/// Async `SQLite` store backing the local inbox state and cached source snapshots
#[derive(Debug, Clone)]
pub struct Store {
    pool: SqlitePool,
}

impl Store {
    /// Open or create the `SQLite` database at `path` and apply embedded migrations
    ///
    /// Missing parent directories are created automatically.
    ///
    /// # Errors
    ///
    /// Returns an error if the parent directory cannot be created, the database
    /// cannot be opened, or embedded migrations fail.
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        create_parent_dir(path).await?;
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(BUSY_TIMEOUT)
            .pragma("temp_store", "MEMORY")
            .pragma("cache_size", CACHE_SIZE_KIB)
            .pragma("mmap_size", MMAP_SIZE_BYTES);

        // Keep local SQLite connections open and skip network-style pings so
        // page/statement caches stay warm and acquires stay lock-free.
        let pool = SqlitePoolOptions::new()
            .max_connections(FILE_POOL_MAX_CONNECTIONS)
            .idle_timeout(None)
            .max_lifetime(None)
            .test_before_acquire(false)
            .connect_with(options)
            .await?;

        sqlx::migrate!("./migrations").run(&pool).await?;

        Ok(Self { pool })
    }

    /// Close the underlying connection pool cleanly
    #[cfg(test)]
    pub(crate) async fn close(&self) {
        self.pool.close().await;
    }

    /// Everything stored, to check what a write left behind
    #[cfg(test)]
    pub(crate) async fn saved(&self) -> StartupSnapshot {
        assert_ok!(self.load_startup_snapshot().await)
    }
}

async fn create_parent_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).await?;
    }
    Ok(())
}

#[cfg(test)]
struct TempStore {
    _dir: TempDir,
    path: PathBuf,
    store: Store,
}

#[cfg(test)]
async fn open_temp_store() -> TempStore {
    let dir = assert_ok!(tempdir());
    let path = dir.path().join("tocca.sqlite3");
    let store = assert_ok!(Store::open(&path).await);
    TempStore {
        _dir: dir,
        path,
        store,
    }
}

#[cfg(test)]
fn ts(raw: &str) -> Timestamp {
    assert_ok!(raw.parse())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bench,
        domain::{Context, PrRole, PullRequest},
    };
    use claims::assert_ok;
    use std::{collections::HashMap, fs as std_fs, time::Instant};

    #[tokio::test]
    async fn open_creates_missing_parent_directories_and_reopens_cleanly() {
        let dir = assert_ok!(tempdir());
        let nested_path = dir.path().join("nested/state/tocca.sqlite3");

        let first = assert_ok!(Store::open(&nested_path).await);
        first.close().await;

        let reopened = assert_ok!(Store::open(&nested_path).await);
        assert_eq!(reopened.saved().await.marks, HashMap::new());
        let settings = assert_ok!(
            sqlx::query!(
                r#"
                SELECT
                    lower(journal_mode) AS "journal_mode!: String",
                    CAST(synchronous AS INTEGER) AS "synchronous!: i64",
                    CAST(foreign_keys AS INTEGER) AS "foreign_keys!: i64",
                    CAST(temp_store AS INTEGER) AS "temp_store!: i64",
                    CAST(cache_size AS INTEGER) AS "cache_size!: i64"
                FROM
                    pragma_journal_mode,
                    pragma_synchronous,
                    pragma_foreign_keys,
                    pragma_temp_store,
                    pragma_cache_size
                "#
            )
            .fetch_one(&reopened.pool)
            .await
        );
        assert_eq!(settings.journal_mode, "wal");
        assert_eq!(settings.synchronous, 1, "NORMAL");
        assert_eq!(settings.foreign_keys, 1);
        assert_eq!(settings.temp_store, 2, "MEMORY");
        assert_eq!(settings.cache_size, -16_000);
        reopened.close().await;
    }

    fn bench_pr(repo: &str, idx: u64, comments: u32, at: Timestamp) -> Context {
        Context::PullRequest(PullRequest {
            role: PrRole::Reviewer { requested: true },
            ..bench::pull_request(repo, idx, comments, at)
        })
    }

    async fn replace_all(
        store: &Store,
        jira: &[Context],
        github: &[Context],
        slack: &[Context],
        at: Timestamp,
    ) {
        assert_ok!(store.save_sync_snapshot(Source::Jira, jira, at).await);
        assert_ok!(store.save_sync_snapshot(Source::GitHub, github, at).await);
        assert_ok!(store.save_sync_snapshot(Source::Slack, slack, at).await);
    }

    #[tokio::test]
    #[ignore = "manual performance benchmark"]
    async fn benchmark_500_contexts() {
        const WARMUP: u32 = 5;
        const ITERATIONS: u32 = 50;

        let base_ts = ts("2026-04-08T10:00:00Z");
        let jira = (1_u32..=150)
            .map(|i| Context::Ticket(bench::ticket(i, base_ts)))
            .collect::<Vec<_>>();
        let github = (1_u64..=150)
            .map(|i| bench_pr("acme/backend-service", i, 2, base_ts))
            .collect::<Vec<_>>();
        let slack = (1_u32..=200)
            .map(|i| bench::slack(i, base_ts, |msg| format!("Checking on rollout status for OPS-{i} message {msg}, logs look steady so far.")))
            .collect::<Vec<_>>();
        let single_source_500 = (1_u64..=500)
            .map(|i| bench_pr("acme/monorepo", i, 1, base_ts))
            .collect::<Vec<_>>();

        let mixed_db = open_temp_store().await;
        for _ in 0..WARMUP {
            replace_all(&mixed_db.store, &jira, &github, &slack, base_ts).await;
            assert_eq!(mixed_db.store.saved().await.contexts.len(), 500);
        }

        let cap = usize::try_from(ITERATIONS).expect("fits");
        let mut replace_3_sources = Vec::with_capacity(cap);
        let mut load_warm = Vec::with_capacity(cap);
        for _ in 0..ITERATIONS {
            let start = Instant::now();
            replace_all(&mixed_db.store, &jira, &github, &slack, base_ts).await;
            replace_3_sources.push(start.elapsed());

            let start = Instant::now();
            let loaded = assert_ok!(mixed_db.store.load_startup_snapshot().await).contexts;
            load_warm.push(start.elapsed());
            assert_eq!(loaded.len(), 500);
        }
        mixed_db.store.close().await;

        let mut cold_open_and_load = Vec::with_capacity(20);
        for _ in 0_u32..20 {
            let start = Instant::now();
            let store = assert_ok!(Store::open(&mixed_db.path).await);
            let loaded = assert_ok!(store.load_startup_snapshot().await).contexts;
            cold_open_and_load.push(start.elapsed());
            assert_eq!(loaded.len(), 500);
            store.close().await;
        }

        let single_db = open_temp_store().await;
        for _ in 0..WARMUP {
            assert_ok!(
                single_db
                    .store
                    .save_sync_snapshot(Source::GitHub, &single_source_500, base_ts)
                    .await
            );
        }
        let mut replace_single_500 = Vec::with_capacity(cap);
        for _ in 0..ITERATIONS {
            let start = Instant::now();
            assert_ok!(
                single_db
                    .store
                    .save_sync_snapshot(Source::GitHub, &single_source_500, base_ts)
                    .await
            );
            replace_single_500.push(start.elapsed());
        }
        single_db.store.close().await;

        let db_bytes = assert_ok!(std_fs::metadata(&mixed_db.path)).len();
        println!("BENCHMARK_500_CONTEXTS db_bytes={db_bytes}");
        bench::print_stats("replace_500_single_source_ms", replace_single_500);
        bench::print_stats("replace_500_across_3_sources_ms", replace_3_sources);
        bench::print_stats("load_500_warm_ms", load_warm);
        bench::print_stats("open_and_load_500_ms", cold_open_and_load);
    }
}
