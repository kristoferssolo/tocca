use crate::{
    domain::TicketKey,
    store::{
        Result, Store, StoreError,
        time::{format_timestamp, parse_timestamp},
    },
};
use jiff::Timestamp;
use sqlx::SqliteConnection;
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

    pub(super) async fn load_auto_transitions_with(
        conn: &mut SqliteConnection,
    ) -> Result<HashMap<TicketKey, Timestamp>> {
        let rows = sqlx::query!(
            r#"
            SELECT
                ticket_key,
                merged_at
            FROM
                auto_transitions
            "#
        )
        .fetch_all(conn)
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
    use crate::store::{open_temp_store, ts};
    use claims::{assert_ok, assert_some};

    #[tokio::test]
    async fn records_replaces_and_loads_attempts() {
        let db = open_temp_store().await;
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
            db.store.saved().await.auto_transitions,
            HashMap::from([(tower, later_merge), (bridge, ts("2026-04-08T10:00:00Z"))])
        );
    }
}
