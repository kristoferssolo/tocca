use crate::{
    domain::{ThreadId, Wait},
    store::{
        Result, Store,
        time::{format_timestamp, parse_timestamp},
    },
};
use jiff::Timestamp;
use sqlx::SqliteConnection;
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

    /// Clear each lapsed [`Wait`], given by its thread and when it was set.
    /// A wait set again since stays.
    ///
    /// # Errors
    ///
    /// Returns an error if a database delete or the transaction fails.
    pub async fn clear_lapsed_waits(&self, lapsed: &[(ThreadId, Timestamp)]) -> Result<()> {
        if lapsed.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        for (thread_id, waited_at) in lapsed {
            let thread_id = thread_id.as_str();
            let waited_at = format_timestamp(*waited_at);
            sqlx::query!(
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
        }
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn clear_wait_with(
        conn: &mut SqliteConnection,
        thread_id: &ThreadId,
    ) -> Result<u64> {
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
        .execute(conn)
        .await?;
        Ok(outcome.rows_affected())
    }

    pub(super) async fn load_waits_with(
        conn: &mut SqliteConnection,
    ) -> Result<HashMap<ThreadId, Wait>> {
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
        .fetch_all(conn)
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
        store::{open_temp_store, ts},
    };
    use claims::{assert_ok, assert_ok_eq};
    use rstest::rstest;
    use std::collections::HashMap;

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
    async fn round_trips_waits(#[case] remind_at: Option<&str>) {
        let db = open_temp_store().await;
        let thread_id = ThreadId::for_pull_request("example/blocks", 1);

        assert_ok!(db.store.set_wait(&thread_id, &wait(remind_at)).await);

        assert_eq!(
            db.store.saved().await.waits,
            HashMap::from([(thread_id, wait(remind_at))])
        );
    }

    #[tokio::test]
    async fn a_wait_replaces_the_mark_and_a_mark_replaces_the_wait() {
        let db = open_temp_store().await;
        let thread_id = ThreadId::for_pull_request("example/blocks", 1);
        let snoozed = Mark::Snoozed {
            until: ts("2026-12-15T09:00:00Z"),
        };

        assert_ok!(db.store.set_mark(&thread_id, snoozed).await);
        assert_ok!(db.store.set_wait(&thread_id, &wait(None)).await);
        assert_eq!(db.store.saved().await.marks, HashMap::new());

        assert_ok!(db.store.set_mark(&thread_id, snoozed).await);
        let saved = db.store.saved().await;
        assert_eq!(saved.waits, HashMap::new());
        assert_eq!(saved.marks, HashMap::from([(thread_id, snoozed)]));
    }

    #[tokio::test]
    async fn clearing_a_mark_clears_the_wait() {
        let db = open_temp_store().await;
        let waited = ThreadId::for_pull_request("example/blocks", 1);
        let other = ThreadId::for_pull_request("example/blocks", 2);
        assert_ok!(db.store.set_wait(&waited, &wait(None)).await);
        assert_ok!(db.store.set_wait(&other, &wait(None)).await);

        assert_ok_eq!(db.store.clear_mark(&waited).await, true);
        assert_ok_eq!(db.store.clear_mark(&waited).await, false);
        assert_eq!(
            db.store.saved().await.waits,
            HashMap::from([(other, wait(None))])
        );
    }

    #[tokio::test]
    async fn clearing_a_lapsed_wait_keeps_one_set_again_since() {
        let db = open_temp_store().await;
        let lapsed = ThreadId::for_pull_request("example/blocks", 1);
        let again = ThreadId::for_pull_request("example/blocks", 2);
        let renewed = Wait {
            at: ts("2026-12-14T10:00:00Z"),
            ..wait(None)
        };
        assert_ok!(db.store.set_wait(&lapsed, &wait(None)).await);
        assert_ok!(db.store.set_wait(&again, &renewed).await);

        let old_at = wait(None).at;
        assert_ok!(
            db.store
                .clear_lapsed_waits(&[(lapsed, old_at), (again.clone(), old_at)])
                .await
        );
        assert_eq!(
            db.store.saved().await.waits,
            HashMap::from([(again, renewed)])
        );
    }
}
