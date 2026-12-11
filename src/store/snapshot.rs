use jiff::Timestamp;
use serde::Serialize;

use crate::domain::Context;
use crate::store::contexts::{replace_contexts_in_tx, serialize_snapshot};
use crate::store::shared_prs::encode_pr_number;
use crate::store::time::format_timestamp;
use crate::store::{Result, Source, Store};

#[derive(Serialize)]
struct SharedPrEntry<'a> {
    repo: &'a str,
    number: i64,
}

impl Store {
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
        let batch_json = serialize_snapshot(source, contexts)?;
        let shared_json = serialize_shared_prs(shared_prs)?;
        let source_name = source.as_str();
        let stored_at = format_timestamp(synced_at);

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;

        replace_contexts_in_tx(&mut tx, source_name, batch_json.as_deref()).await?;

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
        .execute(&mut *tx)
        .await?;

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
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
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

    Ok(Some(serde_json::to_string(&entries)?))
}

#[cfg(test)]
mod tests {
    use claims::{assert_err, assert_ok, assert_ok_eq, assert_some, assert_some_eq};
    use rstest::{fixture, rstest};

    use crate::domain::{StatusCategory, Ticket, TicketKey};
    use crate::store::{SyncState, TempStore, open_temp_store};

    use super::*;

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
}
