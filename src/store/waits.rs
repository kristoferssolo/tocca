use crate::{
    domain::{ThreadId, Wait},
    store::{
        Result, Store,
        time::{format_timestamp, parse_timestamp},
    },
};
use jiff::Timestamp;
use sqlx::SqliteExecutor;
use std::collections::HashMap;

impl Store {
    /// Set or overwrite the [`Wait`] of `thread_id`, replacing its snooze or
    /// settle mark, in one transaction
    ///
    /// # Errors
    ///
    /// Returns an error if the baseline cannot be serialized or the database
    /// write fails.
    pub async fn set_wait(&self, thread_id: &ThreadId, wait: &Wait) -> Result<()> {
        let thread_id = thread_id.as_str();
        let waited_at = format_timestamp(wait.at);
        let remind_at = wait.remind_at.map(format_timestamp);
        let baseline = serde_json::to_string(&wait.baseline)?;
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query!(
            r#"
            DELETE FROM
                thread_marks
            WHERE
                thread_id = ?1
            "#,
            thread_id,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            r#"
            INSERT INTO
                thread_waits (thread_id, waited_at, remind_at, baseline)
            VALUES
                (?1, ?2, ?3, ?4) ON CONFLICT (thread_id) DO
            UPDATE
            SET
                waited_at = excluded.waited_at,
                remind_at = excluded.remind_at,
                baseline = excluded.baseline
            "#,
            thread_id,
            waited_at,
            remind_at,
            baseline,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Clear each lapsed [`Wait`], given by its thread and when it was set,
    /// returning how many existed. A wait set again since stays.
    ///
    /// # Errors
    ///
    /// Returns an error if a database delete or the transaction fails.
    pub async fn clear_lapsed_waits(&self, lapsed: &[(ThreadId, Timestamp)]) -> Result<u64> {
        match lapsed {
            [] => Ok(0),
            [(thread_id, waited_at)] => {
                let thread_id = thread_id.as_str();
                let waited_at = format_timestamp(*waited_at);
                let outcome = sqlx::query!(
                    r#"
                    DELETE FROM
                        thread_waits
                    WHERE
                        thread_id = ?1
                        AND waited_at = ?2
                    "#,
                    thread_id,
                    waited_at,
                )
                .execute(&self.pool)
                .await?;
                Ok(outcome.rows_affected())
            }
            _ => {
                let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
                let mut removed: u64 = 0;
                for (thread_id, waited_at) in lapsed {
                    let thread_id = thread_id.as_str();
                    let waited_at = format_timestamp(*waited_at);
                    let outcome = sqlx::query!(
                        r#"
                        DELETE FROM
                            thread_waits
                        WHERE
                            thread_id = ?1
                            AND waited_at = ?2
                        "#,
                        thread_id,
                        waited_at,
                    )
                    .execute(&mut *tx)
                    .await?;
                    removed = removed.saturating_add(outcome.rows_affected());
                }
                tx.commit().await?;
                Ok(removed)
            }
        }
    }

    pub(super) async fn clear_wait_with<'e, E>(executor: E, thread_id: &ThreadId) -> Result<u64>
    where
        E: SqliteExecutor<'e>,
    {
        let thread_id = thread_id.as_str();
        let outcome = sqlx::query!(
            r#"
            DELETE FROM
                thread_waits
            WHERE
                thread_id = ?1
            "#,
            thread_id,
        )
        .execute(executor)
        .await?;
        Ok(outcome.rows_affected())
    }

    /// Load every stored [`Wait`] keyed by [`ThreadId`]
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails or a stored row is malformed.
    pub async fn load_waits(&self) -> Result<HashMap<ThreadId, Wait>> {
        Self::load_waits_with(&self.pool).await
    }

    pub(super) async fn load_waits_with<'e, E>(executor: E) -> Result<HashMap<ThreadId, Wait>>
    where
        E: SqliteExecutor<'e>,
    {
        let rows = sqlx::query!(
            r#"
            SELECT
                thread_id,
                waited_at,
                remind_at,
                baseline
            FROM
                thread_waits
            "#
        )
        .fetch_all(executor)
        .await?;

        let mut waits = HashMap::with_capacity(rows.len());
        for row in rows {
            let wait = Wait {
                at: parse_timestamp("thread_waits.waited_at", &row.waited_at)?,
                remind_at: row
                    .remind_at
                    .map(|raw| parse_timestamp("thread_waits.remind_at", &raw))
                    .transpose()?,
                baseline: serde_json::from_str(&row.baseline)?,
            };
            waits.insert(ThreadId::from_stored(row.thread_id), wait);
        }
        Ok(waits)
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        domain::{Mark, ThreadId, Wait},
        store::{TempStore, open_temp_store},
    };
    use claims::{assert_ok, assert_ok_eq};
    use jiff::Timestamp;
    use rstest::{fixture, rstest};
    use std::collections::HashMap;

    #[fixture]
    async fn db() -> TempStore {
        open_temp_store().await
    }

    fn ts(raw: &str) -> Timestamp {
        assert_ok!(raw.parse())
    }

    fn wait(remind_at: Option<&str>) -> Wait {
        Wait {
            at: ts("2026-12-14T09:00:00Z"),
            remind_at: remind_at.map(ts),
            baseline: vec!["pr:example/blocks#1 mine".to_owned()],
        }
    }

    #[rstest]
    #[case::with_reminder(Some("2026-12-15T09:00:00Z"))]
    #[case::without_reminder(None)]
    #[tokio::test]
    async fn round_trips_waits(#[future] db: TempStore, #[case] remind_at: Option<&str>) {
        let db = db.await;
        let thread_id = ThreadId::for_pull_request("example/blocks", 1);

        assert_ok!(db.store.set_wait(&thread_id, &wait(remind_at)).await);

        assert_ok_eq!(
            db.store.load_waits().await,
            HashMap::from([(thread_id, wait(remind_at))])
        );
    }

    #[rstest]
    #[tokio::test]
    async fn a_wait_replaces_the_mark_and_a_mark_replaces_the_wait(#[future] db: TempStore) {
        let db = db.await;
        let thread_id = ThreadId::for_pull_request("example/blocks", 1);
        let snoozed = Mark::Snoozed {
            until: ts("2026-12-15T09:00:00Z"),
        };

        assert_ok!(db.store.set_mark(&thread_id, snoozed).await);
        assert_ok!(db.store.set_wait(&thread_id, &wait(None)).await);
        assert_ok_eq!(db.store.load_marks().await, HashMap::new());

        assert_ok!(db.store.set_mark(&thread_id, snoozed).await);
        assert_ok_eq!(db.store.load_waits().await, HashMap::new());
        assert_ok_eq!(
            db.store.load_marks().await,
            HashMap::from([(thread_id, snoozed)])
        );
    }

    #[rstest]
    #[tokio::test]
    async fn clearing_a_mark_clears_the_wait(#[future] db: TempStore) {
        let db = db.await;
        let waited = ThreadId::for_pull_request("example/blocks", 1);
        let other = ThreadId::for_pull_request("example/blocks", 2);
        assert_ok!(db.store.set_wait(&waited, &wait(None)).await);
        assert_ok!(db.store.set_wait(&other, &wait(None)).await);

        assert_ok_eq!(db.store.clear_mark(&waited).await, true);
        assert_ok_eq!(db.store.clear_mark(&waited).await, false);
        assert_ok_eq!(
            db.store.load_waits().await,
            HashMap::from([(other, wait(None))])
        );
    }

    #[rstest]
    #[tokio::test]
    async fn clearing_a_lapsed_wait_keeps_one_set_again_since(#[future] db: TempStore) {
        let db = db.await;
        let lapsed = ThreadId::for_pull_request("example/blocks", 1);
        let again = ThreadId::for_pull_request("example/blocks", 2);
        let renewed = Wait {
            at: ts("2026-12-14T10:00:00Z"),
            ..wait(None)
        };
        assert_ok!(db.store.set_wait(&lapsed, &wait(None)).await);
        assert_ok!(db.store.set_wait(&again, &renewed).await);

        let old_at = wait(None).at;
        assert_ok_eq!(
            db.store
                .clear_lapsed_waits(&[(lapsed, old_at), (again.clone(), old_at)])
                .await,
            1
        );
        assert_ok_eq!(
            db.store.load_waits().await,
            HashMap::from([(again, renewed)])
        );
    }
}
