use crate::{
    domain::Source,
    store::{Result, Store, StoreError, time::parse_timestamp},
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;
use std::collections::HashMap;

/// Persisted sync status for one external source
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncState {
    pub last_synced_at: Option<Timestamp>,
    pub last_error: Option<String>,
}

impl Store {
    pub(super) async fn record_sync_error_with(
        conn: &mut SqliteConnection,
        source: Source,
        error: &str,
    ) -> Result<()> {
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
        .execute(conn)
        .await?;

        Ok(())
    }

    pub(super) async fn load_sync_states_with(
        conn: &mut SqliteConnection,
    ) -> Result<HashMap<Source, SyncState>> {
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
        .fetch_all(conn)
        .await?;

        let mut states = HashMap::with_capacity(rows.len());
        for row in rows {
            let source = row
                .source
                .parse()
                .map_err(|_| StoreError::InvalidStoredSource { raw: row.source })?;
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
    use crate::store::{SourceSyncWrite, open_temp_store, ts};
    use claims::assert_ok;

    #[tokio::test]
    async fn tracks_sync_errors_and_successes_per_source() {
        let db = open_temp_store().await;
        let first_sync = ts("2026-04-08T08:00:00Z");
        let second_sync = ts("2026-04-08T08:15:00Z");

        assert_eq!(db.store.saved().await.sync_states.get(&Source::Jira), None);

        // Initial error before any successful sync leaves last_synced_at as None
        assert_ok!(
            db.store
                .save_refresh_batch(&[SourceSyncWrite::Failed {
                    source: Source::Jira,
                    error: "timeout",
                }])
                .await
        );
        assert_eq!(
            db.store.saved().await.sync_states.get(&Source::Jira),
            Some(&SyncState {
                last_synced_at: None,
                last_error: Some("timeout".to_owned()),
            })
        );

        // Success sets last_synced_at and clears last_error
        assert_ok!(
            db.store
                .save_refresh_batch(&[SourceSyncWrite::Succeeded {
                    source: Source::Jira,
                    contexts: None,
                    shared_prs: &[],
                    synced_at: first_sync,
                }])
                .await
        );
        assert_eq!(
            db.store.saved().await.sync_states.get(&Source::Jira),
            Some(&SyncState {
                last_synced_at: Some(first_sync),
                last_error: None,
            })
        );

        // Subsequent error preserves the last successful sync timestamp
        assert_ok!(
            db.store
                .save_refresh_batch(&[SourceSyncWrite::Failed {
                    source: Source::Jira,
                    error: "503 unavailable",
                }])
                .await
        );
        assert_eq!(
            db.store.saved().await.sync_states.get(&Source::Jira),
            Some(&SyncState {
                last_synced_at: Some(first_sync),
                last_error: Some("503 unavailable".to_owned()),
            })
        );

        // Another source stays independent
        assert_ok!(
            db.store
                .save_refresh_batch(&[SourceSyncWrite::Succeeded {
                    source: Source::GitHub,
                    contexts: None,
                    shared_prs: &[],
                    synced_at: second_sync,
                }])
                .await
        );

        assert_eq!(
            db.store.saved().await.sync_states,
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
