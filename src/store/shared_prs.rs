use crate::store::{
    Result, Store, StoreError,
    time::{format_timestamp, parse_timestamp},
};
use jiff::Timestamp;
use sqlx::SqliteExecutor;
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

    /// Return when `(repo, number)` was shared to the review channel, if ever
    ///
    /// # Errors
    ///
    /// Returns an error if `number` exceeds `SQLite`'s signed 64-bit integer
    /// range, the query fails, or the stored timestamp is malformed.
    pub async fn shared_pr_at(&self, repo: &str, number: u64) -> Result<Option<Timestamp>> {
        let pr_number = encode_pr_number(number)?;
        let stored_at = sqlx::query_scalar!(
            r#"
            SELECT
                shared_at
            FROM
                shared_prs
            WHERE
                repo = ?1
                AND pr_number = ?2
            "#,
            repo,
            pr_number,
        )
        .fetch_optional(&self.pool)
        .await?;

        stored_at
            .as_deref()
            .map(|raw| parse_timestamp("shared_prs.shared_at", raw))
            .transpose()
    }

    /// Load all shared pull requests keyed by `(repo, number)` with their share time
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails or any stored row is malformed.
    pub async fn load_shared_prs(&self) -> Result<HashMap<(String, u64), Timestamp>> {
        Self::load_shared_prs_with(&self.pool).await
    }

    pub(super) async fn load_shared_prs_with<'e, E>(
        executor: E,
    ) -> Result<HashMap<(String, u64), Timestamp>>
    where
        E: SqliteExecutor<'e>,
    {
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
        .fetch_all(executor)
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
    use crate::store::{TempStore, open_temp_store};
    use claims::{assert_err, assert_none, assert_ok, assert_some_eq};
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
    async fn records_queries_updates_and_loads_shared_prs(#[future] db: TempStore) {
        let db = db.await;
        let first_at = ts("2026-04-08T09:15:00Z");
        let second_at = ts("2026-04-08T10:30:00Z");
        let updated_at = ts("2026-04-08T11:45:00Z");

        assert_none!(assert_ok!(db.store.shared_pr_at("acme/api", 42).await));

        assert_ok!(db.store.mark_pr_shared("acme/api", 42, first_at).await);
        assert_ok!(db.store.mark_pr_shared("acme/web", 7, second_at).await);
        assert_some_eq!(
            assert_ok!(db.store.shared_pr_at("acme/api", 42).await),
            first_at
        );

        assert_ok!(db.store.mark_pr_shared("acme/api", 42, updated_at).await);
        assert_some_eq!(
            assert_ok!(db.store.shared_pr_at("acme/api", 42).await),
            updated_at
        );

        let all = assert_ok!(db.store.load_shared_prs().await);
        assert_eq!(
            all,
            HashMap::from([
                (("acme/api".to_owned(), 42), updated_at),
                (("acme/web".to_owned(), 7), second_at),
            ])
        );
    }

    #[rstest]
    #[tokio::test]
    async fn rejects_pr_numbers_outside_sqlite_i64_range(#[future] db: TempStore) {
        let db = db.await;
        let too_large = u64::MAX;

        let err = assert_err!(
            db.store
                .mark_pr_shared("acme/api", too_large, ts("2026-04-08T09:00:00Z"))
                .await
        );
        assert!(matches!(err, StoreError::PrNumberOutOfRange { number } if number == too_large));

        let lookup_err = assert_err!(db.store.shared_pr_at("acme/api", too_large).await);
        assert!(matches!(
            lookup_err,
            StoreError::PrNumberOutOfRange { number } if number == too_large
        ));
    }
}
