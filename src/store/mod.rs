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
mod source;
mod sync_state;
mod time;
mod waits;

pub use crate::store::{
    error::{Result, StoreError},
    snapshot::{SourceSyncWrite, StartupSnapshot},
    source::Source,
    sync_state::SyncState,
};
#[cfg(test)]
use claims::assert_ok;
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};
#[cfg(test)]
use std::path::PathBuf;
use std::{path::Path, str::FromStr, time::Duration};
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
        let options = SqliteConnectOptions::new().filename(path);
        Self::connect_with_options(options, false).await
    }

    /// Connect to a `SQLite` database URL (such as `sqlite://path/to.db` or
    /// `sqlite::memory:`) and apply embedded migrations
    ///
    /// Missing parent directories are created for file-backed `sqlite://` URLs.
    ///
    /// # Errors
    ///
    /// Returns an error if the URL is invalid, the parent directory cannot be
    /// created, the database cannot be opened, or embedded migrations fail.
    pub async fn connect(database_url: &str) -> Result<Self> {
        create_url_parent_dir(database_url).await?;
        let options = SqliteConnectOptions::from_str(database_url)?;
        let is_memory = is_in_memory_url(database_url);
        Self::connect_with_options(options, is_memory).await
    }

    /// Close the underlying connection pool cleanly
    pub async fn close(&self) {
        self.pool.close().await;
    }

    async fn connect_with_options(options: SqliteConnectOptions, is_memory: bool) -> Result<Self> {
        let mut options = options
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(BUSY_TIMEOUT)
            .pragma("temp_store", "MEMORY")
            .pragma("cache_size", CACHE_SIZE_KIB)
            .optimize_on_close(true, None);

        if !is_memory {
            options = options.pragma("mmap_size", MMAP_SIZE_BYTES);
        }

        let max_connections = if is_memory {
            1
        } else {
            FILE_POOL_MAX_CONNECTIONS
        };
        // Keep local SQLite connections open and skip network-style pings so
        // page/statement caches stay warm and acquires stay lock-free.
        let pool = SqlitePoolOptions::new()
            .max_connections(max_connections)
            .idle_timeout(None)
            .max_lifetime(None)
            .test_before_acquire(false)
            .connect_with(options)
            .await?;

        sqlx::migrate!("./migrations").run(&pool).await?;

        Ok(Self { pool })
    }
}

fn is_in_memory_url(database_url: &str) -> bool {
    database_url.contains(":memory:") || database_url.contains("mode=memory")
}

async fn create_url_parent_dir(database_url: &str) -> Result<()> {
    let Some(path) = database_url.strip_prefix("sqlite://") else {
        return Ok(());
    };
    if path == ":memory:" || path.starts_with("file:") {
        return Ok(());
    }
    let raw_path = path.split('?').next().unwrap_or(path);
    create_parent_dir(Path::new(raw_path)).await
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
mod tests {
    use super::*;
    use crate::domain::{
        ChannelKind, Checks, Context, Discussion, Message, Person, PrRole, PrState, PullRequest,
        Relations, ReviewDecision, SlackThread, Staging, StatusCategory, Ticket, TicketKey,
    };
    use claims::{assert_ok, assert_ok_eq, assert_some_eq};
    use jiff::Timestamp;
    use rstest::{fixture, rstest};
    use std::{
        collections::HashMap,
        fs as std_fs,
        time::{Duration, Instant},
    };

    #[fixture]
    async fn db() -> TempStore {
        open_temp_store().await
    }

    #[rstest]
    #[tokio::test]
    async fn applies_migrations_from_empty_and_configures_wal_pragmas(#[future] db: TempStore) {
        let db = db.await;

        let journal_mode = assert_ok!(
            sqlx::query_scalar!(
                r#"
                SELECT
                    lower(journal_mode) AS "journal_mode!: String"
                FROM
                    pragma_journal_mode
                "#
            )
            .fetch_one(&db.store.pool)
            .await
        );
        assert_eq!(journal_mode, "wal");

        let synchronous = assert_ok!(
            sqlx::query_scalar!(
                r#"
                PRAGMA synchronous
                "#
            )
            .fetch_one(&db.store.pool)
            .await
        );
        // SQLite represents synchronous = NORMAL as 1
        assert_some_eq!(synchronous, 1);

        let foreign_keys = assert_ok!(
            sqlx::query_scalar!(
                r#"
                PRAGMA foreign_keys
                "#
            )
            .fetch_one(&db.store.pool)
            .await
        );
        assert_some_eq!(foreign_keys, 1);

        let temp_store = assert_ok!(
            sqlx::query_scalar!(
                r#"
                PRAGMA temp_store
                "#
            )
            .fetch_one(&db.store.pool)
            .await
        );
        // SQLite represents temp_store = MEMORY as 2
        assert_some_eq!(temp_store, 2);

        let cache_size = assert_ok!(
            sqlx::query_scalar!(
                r#"
                PRAGMA cache_size
                "#
            )
            .fetch_one(&db.store.pool)
            .await
        );
        assert_some_eq!(cache_size, -16_000);

        let tables = assert_ok!(
            sqlx::query_scalar!(
                r#"
                SELECT
                    name
                FROM
                    sqlite_master
                WHERE
                    type = 'table'
                    AND name NOT LIKE '\_%' ESCAPE '\'
                ORDER BY
                    name ASC
                "#
            )
            .fetch_all(&db.store.pool)
            .await
        );
        assert_eq!(
            tables,
            vec![
                Some("auto_transitions".to_owned()),
                Some("cached_contexts".to_owned()),
                Some("context_marks".to_owned()),
                Some("context_reads".to_owned()),
                Some("notes".to_owned()),
                Some("placements".to_owned()),
                Some("read_baseline".to_owned()),
                Some("shared_prs".to_owned()),
                Some("sync_state".to_owned()),
                Some("thread_marks".to_owned()),
                Some("thread_waits".to_owned()),
            ]
        );
    }

    #[tokio::test]
    async fn open_creates_missing_parent_directories_and_reopens_cleanly() {
        let dir = assert_ok!(tempdir());
        let nested_path = dir.path().join("nested/state/tocca.sqlite3");

        let first = assert_ok!(Store::open(&nested_path).await);
        first.close().await;

        let reopened = assert_ok!(Store::open(&nested_path).await);
        assert_ok_eq!(reopened.load_marks().await, HashMap::new());
        reopened.close().await;
    }

    #[tokio::test]
    async fn connect_supports_file_urls_and_in_memory_databases() {
        let dir = assert_ok!(tempdir());
        let file_url = format!(
            "sqlite://{}",
            dir.path().join("nested/url.sqlite3").display()
        );
        let file_store = assert_ok!(Store::connect(&file_url).await);
        assert_ok_eq!(file_store.load_contexts().await, Vec::new());
        file_store.close().await;

        let mem_store = assert_ok!(Store::connect("sqlite::memory:").await);
        assert_ok_eq!(mem_store.list_notes().await, Vec::new());
        mem_store.close().await;
    }

    fn bench_ticket(idx: u32, at: Timestamp) -> Context {
        Context::Ticket(Ticket {
            key: TicketKey::parse(&format!("OPS-{idx}")).expect("valid ticket key"),
            summary: format!("Harden background sync retry queue and metrics batch #{idx}"),
            status: "In Progress".to_owned(),
            category: StatusCategory::InProgress,
            url: format!("https://jira.example.test/browse/OPS-{idx}"),
            updated_at: at,
            discussion: Discussion::default(),
            relations: Relations::default(),
            not_mine: false,
            unavailable: None,
        })
    }

    fn bench_pr(repo: &str, idx: u64, comments: u32, at: Timestamp) -> Context {
        let unanswered = (1_u32..=comments)
            .map(|comment| Message {
                author: Person {
                    id: format!("rev-{comment}"),
                    name: format!("Reviewer {comment}"),
                },
                from_me: false,
                text: format!(
                    "Should we cap retries when the upstream returns 429 on attempt {comment}?"
                ),
                at,
                url: Some(format!(
                    "https://github.example.test/{repo}/pull/{idx}#r{comment}"
                )),
                mentions_me: false,
            })
            .collect();
        Context::PullRequest(PullRequest {
            repo: repo.to_owned(),
            number: idx,
            title: format!("OPS-{idx}: Tighten idempotency checks for webhook ingest"),
            url: format!("https://github.example.test/{repo}/pull/{idx}"),
            description: String::new(),
            author: Person {
                id: format!("dev-{idx}"),
                name: format!("Developer {idx}"),
            },
            role: PrRole::Reviewer { requested: true },
            state: PrState::Open,
            checks: Checks::Passing,
            review: ReviewDecision::Pending,
            unanswered,
            reviewed_at: None,
            ticket: TicketKey::parse(&format!("OPS-{idx}")),
            updated_at: at,
            merged_at: None,
            head_branch: String::new(),
            base_branch: String::new(),
            staging: Staging::Untracked,
        })
    }

    fn bench_slack(idx: u32, at: Timestamp) -> Context {
        let messages = (1_u32..=3)
            .map(|msg| Message {
                author: Person {
                    id: format!("U{msg:04}"),
                    name: format!("Teammate {msg}"),
                },
                from_me: msg == 2,
                text: format!(
                    "Checking on rollout status for OPS-{idx} message {msg}, logs look steady so far."
                ),
                at,
                url: None,
                mentions_me: false,
            })
            .collect();
        Context::Slack(SlackThread {
            skipped: 0,
            channel_id: format!("C01OPS{idx:03}"),
            channel_name: "backend-ops".to_owned(),
            kind: ChannelKind::Channel,
            thread_ts: format!("171257{idx:04}.000100"),
            permalink: format!(
                "https://slack.example.test/archives/C01OPS{idx:03}/p171257{idx:04}000100"
            ),
            messages,
            ticket: TicketKey::parse(&format!("OPS-{idx}")),
        })
    }

    fn print_bench_stats(label: &str, mut samples: Vec<Duration>) {
        samples.sort_unstable();
        let count = u32::try_from(samples.len()).expect("sample count fits u32");
        let total_ms: f64 = samples.iter().map(|d| d.as_secs_f64() * 1000.0).sum();
        let min_ms = samples[0].as_secs_f64() * 1000.0;
        let p50_ms = samples[samples.len() / 2].as_secs_f64() * 1000.0;
        let p95_ms = samples[samples.len().saturating_mul(95) / 100].as_secs_f64() * 1000.0;
        let mean_ms = total_ms / f64::from(count);
        println!("{label}: min={min_ms:.3} p50={p50_ms:.3} p95={p95_ms:.3} mean={mean_ms:.3}");
    }

    #[tokio::test]
    #[ignore = "manual performance benchmark"]
    async fn benchmark_500_contexts() {
        const WARMUP: u32 = 5;
        const ITERATIONS: u32 = 50;

        let base_ts: Timestamp = assert_ok!("2026-04-08T10:00:00Z".parse());
        let jira = (1_u32..=150)
            .map(|i| bench_ticket(i, base_ts))
            .collect::<Vec<_>>();
        let github = (1_u64..=150)
            .map(|i| bench_pr("acme/backend-service", i, 2, base_ts))
            .collect::<Vec<_>>();
        let slack = (1_u32..=200)
            .map(|i| bench_slack(i, base_ts))
            .collect::<Vec<_>>();
        let single_source_500 = (1_u64..=500)
            .map(|i| bench_pr("acme/monorepo", i, 1, base_ts))
            .collect::<Vec<_>>();

        let mixed_db = open_temp_store().await;
        for _ in 0..WARMUP {
            assert_ok!(mixed_db.store.replace_contexts(Source::Jira, &jira).await);
            assert_ok!(
                mixed_db
                    .store
                    .replace_contexts(Source::GitHub, &github)
                    .await
            );
            assert_ok!(mixed_db.store.replace_contexts(Source::Slack, &slack).await);
            assert_eq!(assert_ok!(mixed_db.store.load_contexts().await).len(), 500);
        }

        let cap = usize::try_from(ITERATIONS).expect("fits");
        let mut replace_3_sources = Vec::with_capacity(cap);
        let mut load_warm = Vec::with_capacity(cap);
        for _ in 0..ITERATIONS {
            let start = Instant::now();
            assert_ok!(mixed_db.store.replace_contexts(Source::Jira, &jira).await);
            assert_ok!(
                mixed_db
                    .store
                    .replace_contexts(Source::GitHub, &github)
                    .await
            );
            assert_ok!(mixed_db.store.replace_contexts(Source::Slack, &slack).await);
            replace_3_sources.push(start.elapsed());

            let start = Instant::now();
            let loaded = assert_ok!(mixed_db.store.load_contexts().await);
            load_warm.push(start.elapsed());
            assert_eq!(loaded.len(), 500);
        }
        mixed_db.store.close().await;

        let mut cold_open_and_load = Vec::with_capacity(20);
        for _ in 0_u32..20 {
            let start = Instant::now();
            let store = assert_ok!(Store::open(&mixed_db.path).await);
            let loaded = assert_ok!(store.load_contexts().await);
            cold_open_and_load.push(start.elapsed());
            assert_eq!(loaded.len(), 500);
            store.close().await;
        }

        let single_db = open_temp_store().await;
        for _ in 0..WARMUP {
            assert_ok!(
                single_db
                    .store
                    .replace_contexts(Source::GitHub, &single_source_500)
                    .await
            );
        }
        let mut replace_single_500 = Vec::with_capacity(cap);
        for _ in 0..ITERATIONS {
            let start = Instant::now();
            assert_ok!(
                single_db
                    .store
                    .replace_contexts(Source::GitHub, &single_source_500)
                    .await
            );
            replace_single_500.push(start.elapsed());
        }
        single_db.store.close().await;

        let db_bytes = assert_ok!(std_fs::metadata(&mixed_db.path)).len();
        println!("BENCHMARK_500_CONTEXTS db_bytes={db_bytes}");
        print_bench_stats("replace_500_single_source_ms", replace_single_500);
        print_bench_stats("replace_500_across_3_sources_ms", replace_3_sources);
        print_bench_stats("load_500_warm_ms", load_warm);
        print_bench_stats("open_and_load_500_ms", cold_open_and_load);
    }
}
