use crate::{
    domain::TicketKey,
    store::{
        Result, Store, StoreError,
        time::{format_timestamp, parse_timestamp},
    },
};
use jiff::Timestamp;
use sqlx::SqliteExecutor;
use std::collections::HashMap;

impl Store {
    /// Record an automatic transition attempt for `key` covering pull requests
    /// merged up to `merged_at`
    ///
    /// Re-recording a ticket replaces its previous attempt.
    ///
    /// # Errors
    ///
    /// Returns an error if the database write fails.
    pub async fn record_auto_transition(
        &self,
        key: &TicketKey,
        merged_at: Timestamp,
        attempted_at: Timestamp,
    ) -> Result<()> {
        let ticket_key = key.as_str();
        let merged_at = format_timestamp(merged_at);
        let attempted_at = format_timestamp(attempted_at);

        sqlx::query!(
            r#"
            INSERT INTO
                auto_transitions (ticket_key, merged_at, attempted_at)
            VALUES
                (?1, ?2, ?3) ON CONFLICT (ticket_key) DO
            UPDATE
            SET
                merged_at = excluded.merged_at,
                attempted_at = excluded.attempted_at
            "#,
            ticket_key,
            merged_at,
            attempted_at,
        )
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    /// Load the latest attempted merge time for each ticket
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails or any stored row is malformed.
    pub async fn load_auto_transitions(&self) -> Result<HashMap<TicketKey, Timestamp>> {
        Self::load_auto_transitions_with(&self.pool).await
    }

    pub(super) async fn load_auto_transitions_with<'e, E>(
        executor: E,
    ) -> Result<HashMap<TicketKey, Timestamp>>
    where
        E: SqliteExecutor<'e>,
    {
        let rows = sqlx::query!(
            r#"
            SELECT
                ticket_key,
                merged_at
            FROM
                auto_transitions
            "#
        )
        .fetch_all(executor)
        .await?;

        let mut attempts = HashMap::with_capacity(rows.len());
        for row in rows {
            let key =
                TicketKey::parse(&row.ticket_key).ok_or(StoreError::InvalidStoredTicketKey {
                    raw: row.ticket_key,
                })?;
            let merged_at = parse_timestamp("auto_transitions.merged_at", &row.merged_at)?;
            attempts.insert(key, merged_at);
        }
        Ok(attempts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{TempStore, open_temp_store};
    use claims::{assert_ok, assert_some};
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
    async fn records_replaces_and_loads_attempts(#[future] db: TempStore) {
        let db = db.await;
        let tower = assert_some!(TicketKey::parse("OPS-42"));
        let bridge = assert_some!(TicketKey::parse("OPS-7"));
        let later_merge = ts("2026-04-09T08:00:00Z");

        assert_ok!(
            db.store
                .record_auto_transition(
                    &tower,
                    ts("2026-04-08T09:00:00Z"),
                    ts("2026-04-08T09:30:00Z")
                )
                .await
        );
        assert_ok!(
            db.store
                .record_auto_transition(
                    &bridge,
                    ts("2026-04-08T10:00:00Z"),
                    ts("2026-04-08T10:30:00Z")
                )
                .await
        );
        assert_ok!(
            db.store
                .record_auto_transition(&tower, later_merge, ts("2026-04-09T08:30:00Z"))
                .await
        );

        assert_eq!(
            assert_ok!(db.store.load_auto_transitions().await),
            HashMap::from([(tower, later_merge), (bridge, ts("2026-04-08T10:00:00Z"))])
        );
    }
}
