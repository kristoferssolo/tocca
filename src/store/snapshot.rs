use crate::{
    domain::{Context, ContextMark, Mark, Note, Placement, ReadState, ThreadId, TicketKey, Wait},
    store::{
        Result, Source, Store, SyncState,
        contexts::{replace_contexts_in_tx, serialize_snapshot},
        shared_prs::encode_pr_number,
        time::format_timestamp,
    },
};
use jiff::Timestamp;
use serde::Serialize;
use sqlx::{Sqlite, Transaction};
use std::{collections::HashMap, io};

/// All persisted tables needed to build the initial inbox snapshot
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupSnapshot {
    pub contexts: Vec<Context>,
    pub notes: Vec<Note>,
    pub marks: HashMap<ThreadId, Mark>,
    /// Work items the user put in Waiting by hand
    pub waits: HashMap<ThreadId, Wait>,
    /// Statuses set by hand on single contexts, by [`crate::domain::Context::key`]
    pub context_marks: HashMap<String, ContextMark>,
    /// Contexts the user placed by hand, by [`crate::domain::Context::key`]
    pub placements: HashMap<String, Placement>,
    pub reads: ReadState,
    pub shared_prs: HashMap<(String, u64), Timestamp>,
    /// Latest merge time covered by each ticket's automatic transition attempt
    pub auto_transitions: HashMap<TicketKey, Timestamp>,
    pub sync_states: HashMap<Source, SyncState>,
}

/// Per-source persistence operation batched inside [`Store::save_refresh_batch`]
#[derive(Debug)]
pub enum SourceSyncWrite<'a> {
    /// Source fetch succeeded; pass `contexts: None` when cached rows did not change
    Succeeded {
        source: Source,
        contexts: Option<&'a [Context]>,
        shared_prs: &'a [(&'a str, u64)],
        synced_at: Timestamp,
    },
    /// Source fetch failed; records `error` while preserving any prior `last_synced_at`
    Failed { source: Source, error: &'a str },
}

enum ContextsWrite {
    Unchanged,
    Replace(Option<String>),
}

enum PreparedWrite<'a> {
    Succeeded {
        source_name: &'static str,
        contexts: ContextsWrite,
        shared_json: Option<String>,
        stored_at: String,
    },
    Failed {
        source: Source,
        error: &'a str,
    },
}

#[derive(Serialize)]
struct SharedPrEntry<'a> {
    repo: &'a str,
    number: i64,
}

impl Store {
    /// Load every table needed at startup in one read transaction on a single connection
    ///
    /// Keeping every read on the already-open connection avoids opening extra
    /// pool connections during startup and guarantees a consistent snapshot.
    ///
    /// # Errors
    ///
    /// Returns an error if the transaction or any query fails, or if a stored row
    /// cannot be decoded.
    pub async fn load_startup_snapshot(&self) -> Result<StartupSnapshot> {
        let mut tx = self.pool.begin().await?;
        let contexts = Self::load_contexts_with(&mut *tx).await?;
        let notes = Self::list_notes_with(&mut *tx).await?;
        let marks = Self::load_marks_with(&mut *tx).await?;
        let waits = Self::load_waits_with(&mut *tx).await?;
        let context_marks = Self::load_context_marks_with(&mut *tx).await?;
        let placements = Self::load_placements_with(&mut *tx).await?;
        let reads = Self::load_reads_with(&mut tx).await?;
        let shared_prs = Self::load_shared_prs_with(&mut *tx).await?;
        let auto_transitions = Self::load_auto_transitions_with(&mut *tx).await?;
        let sync_states = Self::load_sync_states_with(&mut *tx).await?;
        tx.commit().await?;

        Ok(StartupSnapshot {
            contexts,
            notes,
            marks,
            waits,
            context_marks,
            placements,
            reads,
            shared_prs,
            auto_transitions,
            sync_states,
        })
    }
    /// Atomically replace cached contexts for `source` and record sync success at `synced_at`
    ///
    /// Validation and JSON serialization happen before opening the write
    /// transaction. If any step fails, the transaction rolls back and both the
    /// previous snapshot and prior sync state stay intact.
    ///
    /// # Errors
    ///
    /// Returns an error if any context does not belong to `source`, if JSON
    /// serialization fails, or if the database transaction fails.
    pub async fn save_sync_snapshot(
        &self,
        source: Source,
        contexts: &[Context],
        synced_at: Timestamp,
    ) -> Result<()> {
        self.save_sync_snapshot_with_shared_prs(source, contexts, &[], synced_at)
            .await
    }

    /// Atomically replace cached contexts for `source`, record sync success at
    /// `synced_at`, and record any newly discovered shared pull requests
    ///
    /// Existing rows in `shared_prs` keep their original timestamp so
    /// re-observing a PR in the review channel never overwrites when it was
    /// first shared.
    ///
    /// # Errors
    ///
    /// Returns an error if any context does not belong to `source`, if a pull
    /// request number exceeds `SQLite`'s signed 64-bit integer range, if JSON
    /// serialization fails, or if the database transaction fails.
    pub async fn save_sync_snapshot_with_shared_prs(
        &self,
        source: Source,
        contexts: &[Context],
        shared_prs: &[(&str, u64)],
        synced_at: Timestamp,
    ) -> Result<()> {
        self.save_refresh_batch(&[SourceSyncWrite::Succeeded {
            source,
            contexts: Some(contexts),
            shared_prs,
            synced_at,
        }])
        .await
    }

    /// Persist a batch of per-source refresh outcomes in one `SQLite` transaction
    ///
    /// All validation and JSON serialization happen before opening the write
    /// transaction. Sources whose `contexts` is `None` skip rewriting
    /// `cached_contexts` and only update `sync_state` (and any new `shared_prs`).
    ///
    /// # Errors
    ///
    /// Returns an error if any context does not belong to its source, if a pull
    /// request number exceeds `SQLite`'s signed 64-bit integer range, if JSON
    /// serialization fails, or if the transaction fails (rolling back the batch).
    pub async fn save_refresh_batch(&self, writes: &[SourceSyncWrite<'_>]) -> Result<()> {
        if writes.is_empty() {
            return Ok(());
        }

        let mut prepared = Vec::with_capacity(writes.len());
        for write in writes {
            match *write {
                SourceSyncWrite::Succeeded {
                    source,
                    contexts,
                    shared_prs,
                    synced_at,
                } => {
                    let contexts = match contexts {
                        Some(slice) => ContextsWrite::Replace(serialize_snapshot(source, slice)?),
                        None => ContextsWrite::Unchanged,
                    };
                    let shared_json = serialize_shared_prs(shared_prs)?;
                    prepared.push(PreparedWrite::Succeeded {
                        source_name: source.as_str(),
                        contexts,
                        shared_json,
                        stored_at: format_timestamp(synced_at),
                    });
                }
                SourceSyncWrite::Failed { source, error } => {
                    prepared.push(PreparedWrite::Failed { source, error });
                }
            }
        }

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        for write in prepared {
            match write {
                PreparedWrite::Succeeded {
                    source_name,
                    contexts,
                    shared_json,
                    stored_at,
                } => {
                    if let ContextsWrite::Replace(batch_json) = contexts {
                        replace_contexts_in_tx(&mut tx, source_name, batch_json.as_deref()).await?;
                    }
                    Self::upsert_sync_success_in_tx(&mut tx, source_name, &stored_at).await?;
                    Self::insert_shared_prs_in_tx(&mut tx, &stored_at, shared_json.as_deref())
                        .await?;
                }
                PreparedWrite::Failed { source, error } => {
                    Self::record_sync_error_with(&mut *tx, source, error).await?;
                }
            }
        }

        tx.commit().await?;
        Ok(())
    }

    async fn upsert_sync_success_in_tx(
        tx: &mut Transaction<'_, Sqlite>,
        source_name: &str,
        stored_at: &str,
    ) -> Result<()> {
        sqlx::query!(
            r#"
            INSERT INTO
                sync_state (source, last_synced_at, last_error)
            VALUES
                (?1, ?2, NULL) ON CONFLICT (source) DO
            UPDATE
            SET
                last_synced_at = excluded.last_synced_at,
                last_error = NULL
            "#,
            source_name,
            stored_at,
        )
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    async fn insert_shared_prs_in_tx(
        tx: &mut Transaction<'_, Sqlite>,
        stored_at: &str,
        shared_json: Option<&str>,
    ) -> Result<()> {
        if let Some(shared_json) = shared_json {
            sqlx::query!(
                r#"
                INSERT
                    OR IGNORE INTO shared_prs (repo, pr_number, shared_at)
                SELECT
                    json_extract(value, '$.repo'),
                    json_extract(value, '$.number'),
                    ?1
                FROM
                    json_each(?2)
                "#,
                stored_at,
                shared_json,
            )
            .execute(&mut **tx)
            .await?;
        }
        Ok(())
    }
}

fn serialize_shared_prs(shared_prs: &[(&str, u64)]) -> Result<Option<String>> {
    if shared_prs.is_empty() {
        return Ok(None);
    }

    let mut entries = Vec::with_capacity(shared_prs.len());
    for &(repo, number) in shared_prs {
        entries.push(SharedPrEntry {
            repo,
            number: encode_pr_number(number)?,
        });
    }

    let mut buf = Vec::with_capacity(shared_prs.len().saturating_mul(64));
    serde_json::to_writer(&mut buf, &entries)?;
    let json = String::from_utf8(buf)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok(Some(json))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{Discussion, Relations, StatusCategory, Ticket, TicketKey},
        store::{SyncState, TempStore, open_temp_store},
    };
    use claims::{assert_err, assert_ok, assert_ok_eq, assert_some, assert_some_eq};
    use rstest::{fixture, rstest};

    #[fixture]
    async fn db() -> TempStore {
        open_temp_store().await
    }

    fn ts(raw: &str) -> Timestamp {
        assert_ok!(raw.parse())
    }

    fn ticket(key: &str, summary: &str) -> Context {
        Context::Ticket(Ticket {
            key: assert_some!(TicketKey::parse(key)),
            summary: summary.to_owned(),
            status: "In Progress".to_owned(),
            category: StatusCategory::InProgress,
            url: format!("https://jira.example.test/browse/{key}"),
            updated_at: ts("2026-04-08T10:00:00Z"),
            discussion: Discussion::default(),
            relations: Relations::default(),
            not_mine: false,
            unavailable: None,
        })
    }

    #[rstest]
    #[tokio::test]
    async fn saves_snapshot_and_clears_prior_error_atomically(#[future] db: TempStore) {
        let db = db.await;
        let synced_at = ts("2026-04-08T12:00:00Z");
        let tickets = vec![ticket("OPS-1", "Fix retry budget")];

        assert_ok!(db.store.record_sync_error(Source::Jira, "503").await);
        assert_ok!(
            db.store
                .save_sync_snapshot(Source::Jira, &tickets, synced_at)
                .await
        );

        assert_ok_eq!(
            db.store.load_contexts_for_source(Source::Jira).await,
            tickets
        );
        assert_some_eq!(
            assert_ok!(db.store.sync_state(Source::Jira).await),
            SyncState {
                last_synced_at: Some(synced_at),
                last_error: None,
            }
        );
    }

    #[rstest]
    #[tokio::test]
    async fn rolls_back_snapshot_and_sync_state_together_on_failure(#[future] db: TempStore) {
        let db = db.await;
        let initial_at = ts("2026-04-08T09:00:00Z");
        let original = vec![ticket("OPS-1", "Original")];

        assert_ok!(
            db.store
                .save_sync_snapshot(Source::Jira, &original, initial_at)
                .await
        );
        assert_ok!(db.store.record_sync_error(Source::Jira, "timeout").await);

        let duplicate_batch = vec![
            ticket("OPS-2", "First"),
            ticket("OPS-2", "Duplicate key aborts transaction"),
        ];
        assert_err!(
            db.store
                .save_sync_snapshot(Source::Jira, &duplicate_batch, ts("2026-04-08T10:00:00Z"))
                .await
        );

        assert_ok_eq!(
            db.store.load_contexts_for_source(Source::Jira).await,
            original
        );
        assert_some_eq!(
            assert_ok!(db.store.sync_state(Source::Jira).await),
            SyncState {
                last_synced_at: Some(initial_at),
                last_error: Some("timeout".to_owned()),
            }
        );
    }

    #[rstest]
    #[tokio::test]
    async fn records_discovered_shared_prs_without_overwriting_existing_timestamps(
        #[future] db: TempStore,
    ) {
        let db = db.await;
        let earlier = ts("2026-04-08T08:00:00Z");
        let synced_at = ts("2026-04-08T12:00:00Z");

        assert_ok!(db.store.mark_pr_shared("acme/api", 10, earlier).await);
        assert_ok!(
            db.store
                .save_sync_snapshot_with_shared_prs(
                    Source::Slack,
                    &[],
                    &[("acme/api", 10), ("acme/api", 11)],
                    synced_at,
                )
                .await
        );

        assert_some_eq!(
            assert_ok!(db.store.shared_pr_at("acme/api", 10).await),
            earlier
        );
        assert_some_eq!(
            assert_ok!(db.store.shared_pr_at("acme/api", 11).await),
            synced_at
        );
    }

    #[rstest]
    #[tokio::test]
    async fn loads_all_startup_tables_in_one_snapshot(#[future] db: TempStore) {
        let db = db.await;
        let synced_at = ts("2026-04-08T12:00:00Z");
        let snooze_until = ts("2026-04-09T09:00:00Z");
        let tickets = vec![ticket("OPS-7", "Load everything at once")];
        let thread_id = ThreadId::for_ticket(&assert_some!(TicketKey::parse("OPS-7")));

        assert_ok!(
            db.store
                .save_sync_snapshot_with_shared_prs(
                    Source::Jira,
                    &tickets,
                    &[("acme/api", 7)],
                    synced_at,
                )
                .await
        );
        let note = assert_ok!(
            db.store
                .create_note(Some(&thread_id), "Keep an eye on this", synced_at)
                .await
        );
        assert_ok!(
            db.store
                .set_mark(
                    &thread_id,
                    Mark::Snoozed {
                        until: snooze_until,
                    },
                )
                .await
        );
        let key = assert_some!(TicketKey::parse("OPS-1"));
        assert_ok!(
            db.store
                .record_auto_transition(&key, synced_at, synced_at)
                .await
        );

        let startup = assert_ok!(db.store.load_startup_snapshot().await);
        assert_eq!(startup.contexts, tickets);
        assert_eq!(startup.notes, vec![note]);
        assert_eq!(
            startup.marks.get(&thread_id),
            Some(&Mark::Snoozed {
                until: snooze_until,
            })
        );
        assert_eq!(
            startup.shared_prs.get(&("acme/api".to_owned(), 7)),
            Some(&synced_at)
        );
        assert_eq!(startup.auto_transitions, HashMap::from([(key, synced_at)]));
        assert_eq!(
            startup.sync_states.get(&Source::Jira),
            Some(&SyncState {
                last_synced_at: Some(synced_at),
                last_error: None,
            })
        );
    }

    #[rstest]
    #[tokio::test]
    async fn refresh_batch_skips_unchanged_contexts_and_rolls_back_atomically(
        #[future] db: TempStore,
    ) {
        let db = db.await;
        let first_at = ts("2026-04-08T09:00:00Z");
        let second_at = ts("2026-04-08T10:00:00Z");
        let original = vec![ticket("OPS-1", "Original")];

        assert_ok!(
            db.store
                .save_sync_snapshot(Source::Jira, &original, first_at)
                .await
        );

        // Passing contexts: None updates sync_state without touching cached_contexts.
        assert_ok!(
            db.store
                .save_refresh_batch(&[
                    SourceSyncWrite::Succeeded {
                        source: Source::Jira,
                        contexts: None,
                        shared_prs: &[],
                        synced_at: second_at,
                    },
                    SourceSyncWrite::Failed {
                        source: Source::GitHub,
                        error: "503",
                    },
                ])
                .await
        );
        assert_ok_eq!(
            db.store.load_contexts_for_source(Source::Jira).await,
            original
        );
        assert_some_eq!(
            assert_ok!(db.store.sync_state(Source::Jira).await),
            SyncState {
                last_synced_at: Some(second_at),
                last_error: None,
            }
        );
        assert_some_eq!(
            assert_ok!(db.store.sync_state(Source::GitHub).await),
            SyncState {
                last_synced_at: None,
                last_error: Some("503".to_owned()),
            }
        );

        // A failure in one source rolls back the entire batch.
        let duplicate = vec![ticket("OPS-2", "First"), ticket("OPS-2", "Duplicate")];
        let third_at = ts("2026-04-08T11:00:00Z");
        assert_err!(
            db.store
                .save_refresh_batch(&[
                    SourceSyncWrite::Succeeded {
                        source: Source::Slack,
                        contexts: Some(&[]),
                        shared_prs: &[("acme/api", 99)],
                        synced_at: third_at,
                    },
                    SourceSyncWrite::Succeeded {
                        source: Source::Jira,
                        contexts: Some(&duplicate),
                        shared_prs: &[],
                        synced_at: third_at,
                    },
                ])
                .await
        );
        assert_eq!(
            assert_ok!(db.store.shared_pr_at("acme/api", 99).await),
            None
        );
        assert_ok_eq!(
            db.store.load_contexts_for_source(Source::Jira).await,
            original
        );
    }
}
