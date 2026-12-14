use crate::{
    domain::{Mark, ThreadId},
    store::{
        Result, Store, StoreError,
        time::{format_timestamp, parse_timestamp},
    },
};
use sqlx::SqliteExecutor;
use std::collections::HashMap;

const MARK_KIND_SNOOZED: &str = "snoozed";
const MARK_KIND_SETTLED: &str = "settled";

impl Store {
    /// Set or overwrite the manual [`Mark`] for `thread_id`, replacing its
    /// [`crate::domain::Wait`], in one transaction
    ///
    /// # Errors
    ///
    /// Returns an error if the database write fails.
    pub async fn set_mark(&self, thread_id: &ThreadId, mark: Mark) -> Result<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        Self::clear_wait_with(&mut *tx, thread_id).await?;
        let thread_id = thread_id.as_str();
        let (kind, timestamp) = encode_mark(mark);

        sqlx::query!(
            r#"
            INSERT INTO
                thread_marks (thread_id, kind, mark_at)
            VALUES
                (?1, ?2, ?3) ON CONFLICT (thread_id) DO
            UPDATE
            SET
                kind = excluded.kind,
                mark_at = excluded.mark_at
            "#,
            thread_id,
            kind,
            timestamp,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(())
    }

    /// Clear any manual [`Mark`] or [`crate::domain::Wait`] for `thread_id`,
    /// returning whether one existed
    ///
    /// # Errors
    ///
    /// Returns an error if the database delete fails.
    pub async fn clear_mark(&self, thread_id: &ThreadId) -> Result<bool> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let waits = Self::clear_wait_with(&mut *tx, thread_id).await?;
        let thread_id = thread_id.as_str();
        let outcome = sqlx::query!(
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
        tx.commit().await?;

        Ok(outcome.rows_affected() > 0 || waits > 0)
    }

    /// Load all stored thread marks keyed by [`ThreadId`]
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails or a stored mark row is malformed.
    pub async fn load_marks(&self) -> Result<HashMap<ThreadId, Mark>> {
        Self::load_marks_with(&self.pool).await
    }

    pub(super) async fn load_marks_with<'e, E>(executor: E) -> Result<HashMap<ThreadId, Mark>>
    where
        E: SqliteExecutor<'e>,
    {
        let rows = sqlx::query!(
            r#"
            SELECT
                thread_id,
                kind,
                mark_at
            FROM
                thread_marks
            "#
        )
        .fetch_all(executor)
        .await?;

        let mut marks = HashMap::with_capacity(rows.len());
        for row in rows {
            let mark = decode_mark(&row.kind, &row.mark_at)?;
            marks.insert(ThreadId::from_stored(row.thread_id), mark);
        }
        Ok(marks)
    }
}

fn encode_mark(mark: Mark) -> (&'static str, String) {
    match mark {
        Mark::Snoozed { until } => (MARK_KIND_SNOOZED, format_timestamp(until)),
        Mark::Settled { at } => (MARK_KIND_SETTLED, format_timestamp(at)),
    }
}

fn decode_mark(kind: &str, raw_at: &str) -> Result<Mark> {
    let timestamp = parse_timestamp("thread_marks.mark_at", raw_at)?;
    match kind {
        MARK_KIND_SNOOZED => Ok(Mark::Snoozed { until: timestamp }),
        MARK_KIND_SETTLED => Ok(Mark::Settled { at: timestamp }),
        _ => Err(StoreError::InvalidStoredMarkKind {
            kind: kind.to_owned(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::TicketKey,
        store::{TempStore, open_temp_store},
    };
    use claims::{assert_err, assert_ok, assert_ok_eq, assert_some};
    use jiff::Timestamp;
    use rstest::{fixture, rstest};

    #[fixture]
    async fn db() -> TempStore {
        open_temp_store().await
    }

    fn ts(raw: &str) -> Timestamp {
        assert_ok!(raw.parse())
    }

    fn ticket_thread(key: &str) -> ThreadId {
        ThreadId::for_ticket(&assert_some!(TicketKey::parse(key)))
    }

    #[rstest]
    #[case::snoozed(Mark::Snoozed { until: ts("2026-04-10T09:00:00Z") })]
    #[case::settled(Mark::Settled { at: ts("2026-04-08T15:30:00.123456789Z") })]
    #[tokio::test]
    async fn round_trips_marks(#[future] db: TempStore, #[case] mark: Mark) {
        let db = db.await;
        let thread_id = ticket_thread("OPS-101");

        assert_ok!(db.store.set_mark(&thread_id, mark).await);

        let marks = assert_ok!(db.store.load_marks().await);
        assert_eq!(marks, HashMap::from([(thread_id, mark)]));
    }

    #[rstest]
    #[tokio::test]
    async fn overwrites_and_clears_marks(#[future] db: TempStore) {
        let db = db.await;
        let first_thread = ticket_thread("OPS-201");
        let second_thread = ThreadId::for_pull_request("acme/api", 17);

        let snoozed = Mark::Snoozed {
            until: ts("2026-04-09T08:00:00Z"),
        };
        let settled = Mark::Settled {
            at: ts("2026-04-09T10:30:00Z"),
        };

        assert_ok!(db.store.set_mark(&first_thread, snoozed).await);
        assert_ok!(db.store.set_mark(&second_thread, snoozed).await);
        assert_ok!(db.store.set_mark(&first_thread, settled).await);

        let marks = assert_ok!(db.store.load_marks().await);
        assert_eq!(
            marks,
            HashMap::from([
                (first_thread.clone(), settled),
                (second_thread.clone(), snoozed),
            ])
        );

        assert_ok_eq!(db.store.clear_mark(&first_thread).await, true);
        assert_ok_eq!(db.store.clear_mark(&first_thread).await, false);

        let remaining = assert_ok!(db.store.load_marks().await);
        assert_eq!(remaining, HashMap::from([(second_thread, snoozed)]));
    }

    #[rstest]
    #[case::unknown_kind("archived", "2026-04-08T12:00:00Z")]
    #[case::bad_timestamp("snoozed", "not-a-timestamp")]
    fn decode_mark_rejects_corrupt_rows(#[case] kind: &str, #[case] raw_at: &str) {
        assert_err!(decode_mark(kind, raw_at));
    }
}
