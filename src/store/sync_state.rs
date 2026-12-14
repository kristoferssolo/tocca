use crate::store::{
    Result, Source, Store,
    time::{format_timestamp, parse_timestamp},
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sqlx::SqliteExecutor;
use std::collections::HashMap;

/// Persisted sync status for one external source
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncState {
    pub last_synced_at: Option<Timestamp>,
    pub last_error: Option<String>,
}

impl Store {
    /// Record a successful sync for `source`, updating `last_synced_at` and clearing `last_error`
    ///
    /// # Errors
    ///
    /// Returns an error if the database write fails.
    pub async fn record_sync_success(&self, source: Source, synced_at: Timestamp) -> Result<()> {
        let source_name = source.as_str();
        let stored_at = format_timestamp(synced_at);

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
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    /// Record a failed sync for `source`, preserving any previous `last_synced_at`
    ///
    /// # Errors
    ///
    /// Returns an error if the database write fails.
    pub async fn record_sync_error(&self, source: Source, error: &str) -> Result<()> {
        Self::record_sync_error_with(&self.pool, source, error).await
    }

    pub(super) async fn record_sync_error_with<'e, E>(
        executor: E,
        source: Source,
        error: &str,
    ) -> Result<()>
    where
        E: SqliteExecutor<'e>,
    {
        let source_name = source.as_str();

        sqlx::query!(
            r#"
            INSERT INTO
                sync_state (source, last_synced_at, last_error)
            VALUES
                (?1, NULL, ?2) ON CONFLICT (source) DO
            UPDATE
            SET
                last_error = excluded.last_error
            "#,
            source_name,
            error,
        )
        .execute(executor)
        .await?;

        Ok(())
    }

    /// Look up the sync state for one `source`
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails or the stored timestamp is malformed.
    pub async fn sync_state(&self, source: Source) -> Result<Option<SyncState>> {
        let source_name = source.as_str();
        let row = sqlx::query!(
            r#"
            SELECT
                last_synced_at,
                last_error
            FROM
                sync_state
            WHERE
                source = ?1
            "#,
            source_name,
        )
        .fetch_optional(&self.pool)
        .await?;

        row.map(|row| decode_sync_state(row.last_synced_at.as_deref(), row.last_error))
            .transpose()
    }

    /// Load sync state for every source that has synced or failed at least once
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails or any stored row is malformed.
    pub async fn load_sync_states(&self) -> Result<HashMap<Source, SyncState>> {
        Self::load_sync_states_with(&self.pool).await
    }

    pub(super) async fn load_sync_states_with<'e, E>(
        executor: E,
    ) -> Result<HashMap<Source, SyncState>>
    where
        E: SqliteExecutor<'e>,
    {
        let rows = sqlx::query!(
            r#"
            SELECT
                source,
                last_synced_at,
                last_error
            FROM
                sync_state
            "#
        )
        .fetch_all(executor)
        .await?;

        let mut states = HashMap::with_capacity(rows.len());
        for row in rows {
            let source: Source = row.source.parse()?;
            let state = decode_sync_state(row.last_synced_at.as_deref(), row.last_error)?;
            states.insert(source, state);
        }
        Ok(states)
    }
}

fn decode_sync_state(raw_synced_at: Option<&str>, last_error: Option<String>) -> Result<SyncState> {
    let last_synced_at = raw_synced_at
        .map(|raw| parse_timestamp("sync_state.last_synced_at", raw))
        .transpose()?;
    Ok(SyncState {
        last_synced_at,
        last_error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{TempStore, open_temp_store};
    use claims::{assert_none, assert_ok, assert_some_eq};
    use rstest::{fixture, rstest};

    #[fixture]
    async fn db() -> TempStore {
        open_temp_store().await
    }

    fn ts(raw: &str) -> Timestamp {
        assert_ok!(raw.parse())
    }

    #[rstest]
    #[tokio::test]
    async fn tracks_sync_errors_and_successes_per_source(#[future] db: TempStore) {
        let db = db.await;
        let first_sync = ts("2026-04-08T08:00:00Z");
        let second_sync = ts("2026-04-08T08:15:00Z");

        assert_none!(assert_ok!(db.store.sync_state(Source::Jira).await));

        // Initial error before any successful sync leaves last_synced_at as None
        assert_ok!(db.store.record_sync_error(Source::Jira, "timeout").await);
        assert_some_eq!(
            assert_ok!(db.store.sync_state(Source::Jira).await),
            SyncState {
                last_synced_at: None,
                last_error: Some("timeout".to_owned()),
            }
        );

        // Success sets last_synced_at and clears last_error
        assert_ok!(db.store.record_sync_success(Source::Jira, first_sync).await);
        assert_some_eq!(
            assert_ok!(db.store.sync_state(Source::Jira).await),
            SyncState {
                last_synced_at: Some(first_sync),
                last_error: None,
            }
        );

        // Subsequent error preserves the last successful sync timestamp
        assert_ok!(
            db.store
                .record_sync_error(Source::Jira, "503 unavailable")
                .await
        );
        assert_some_eq!(
            assert_ok!(db.store.sync_state(Source::Jira).await),
            SyncState {
                last_synced_at: Some(first_sync),
                last_error: Some("503 unavailable".to_owned()),
            }
        );

        // Another source stays independent
        assert_ok!(
            db.store
                .record_sync_success(Source::GitHub, second_sync)
                .await
        );

        let all = assert_ok!(db.store.load_sync_states().await);
        assert_eq!(
            all,
            HashMap::from([
                (
                    Source::Jira,
                    SyncState {
                        last_synced_at: Some(first_sync),
                        last_error: Some("503 unavailable".to_owned()),
                    },
                ),
                (
                    Source::GitHub,
                    SyncState {
                        last_synced_at: Some(second_sync),
                        last_error: None,
                    },
                ),
            ])
        );
    }
}
