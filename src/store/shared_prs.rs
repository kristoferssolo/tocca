use crate::store::{
    Result, Store, StoreError,
    time::{format_timestamp, parse_timestamp},
};
use jiff::Timestamp;
use sqlx::SqliteConnection;
use std::collections::HashMap;

impl Store {
    /// Record that pull request `(repo, number)` was shared to the review channel at `shared_at`
    ///
    /// Re-recording an already-shared pull request updates its stored timestamp.
    ///
    /// # Errors
    ///
    /// Returns an error if `number` exceeds `SQLite`'s signed 64-bit integer
    /// range or if the database write fails.
    pub async fn mark_pr_shared(
        &self,
        repo: &str,
        number: u64,
        shared_at: Timestamp,
    ) -> Result<()> {
        let pr_number = encode_pr_number(number)?;
        let stored_at = format_timestamp(shared_at);

        sqlx::query!(
            r#"
            INSERT INTO
                shared_prs (repo, pr_number, shared_at)
            VALUES
                (?1, ?2, ?3) ON CONFLICT (repo, pr_number) DO
            UPDATE
            SET
                shared_at = excluded.shared_at
            "#,
            repo,
            pr_number,
            stored_at,
        )
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    pub(super) async fn load_shared_prs_with(
        conn: &mut SqliteConnection,
    ) -> Result<HashMap<(String, u64), Timestamp>> {
        let rows = sqlx::query!(
            r#"
            SELECT
                repo,
                pr_number,
                shared_at
            FROM
                shared_prs
            "#
        )
        .fetch_all(conn)
        .await?;

        let mut shared = HashMap::with_capacity(rows.len());
        for row in rows {
            let number = decode_pr_number(row.pr_number)?;
            let shared_at = parse_timestamp("shared_prs.shared_at", &row.shared_at)?;
            shared.insert((row.repo, number), shared_at);
        }
        Ok(shared)
    }
}

pub(super) fn encode_pr_number(number: u64) -> Result<i64> {
    i64::try_from(number).map_err(|_| StoreError::PrNumberOutOfRange { number })
}

fn decode_pr_number(number: i64) -> Result<u64> {
    u64::try_from(number).map_err(|_| StoreError::InvalidStoredPrNumber { number })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Source, SourceSyncWrite, open_temp_store, ts};
    use claims::{assert_err, assert_ok};

    #[tokio::test]
    async fn records_queries_updates_and_loads_shared_prs() {
        let db = open_temp_store().await;
        let first_at = ts("2026-04-08T09:15:00Z");
        let second_at = ts("2026-04-08T10:30:00Z");
        let updated_at = ts("2026-04-08T11:45:00Z");

        assert_eq!(db.store.saved().await.shared_prs, HashMap::new());

        assert_ok!(db.store.mark_pr_shared("acme/api", 42, first_at).await);
        assert_ok!(db.store.mark_pr_shared("acme/web", 7, second_at).await);
        assert_eq!(
            db.store
                .saved()
                .await
                .shared_prs
                .get(&("acme/api".to_owned(), 42)),
            Some(&first_at)
        );

        assert_ok!(db.store.mark_pr_shared("acme/api", 42, updated_at).await);
        assert_eq!(
            db.store.saved().await.shared_prs,
            HashMap::from([
                (("acme/api".to_owned(), 42), updated_at),
                (("acme/web".to_owned(), 7), second_at),
            ])
        );
    }

    #[tokio::test]
    async fn rejects_pr_numbers_outside_sqlite_i64_range() {
        let db = open_temp_store().await;
        let too_large = u64::MAX;
        let synced_at = ts("2026-04-08T09:00:00Z");

        let err = assert_err!(
            db.store
                .mark_pr_shared("acme/api", too_large, synced_at)
                .await
        );
        assert!(matches!(err, StoreError::PrNumberOutOfRange { number } if number == too_large));

        let batch_err = assert_err!(
            db.store
                .save_refresh_batch(&[SourceSyncWrite::Succeeded {
                    source: Source::Slack,
                    contexts: None,
                    shared_prs: &[("acme/api", too_large)],
                    synced_at,
                }])
                .await
        );
        assert!(matches!(
            batch_err,
            StoreError::PrNumberOutOfRange { number } if number == too_large
        ));
    }
}
