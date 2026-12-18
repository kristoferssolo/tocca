use crate::{
    api::{SavedStandup, StandupId},
    domain::ThreadId,
    store::{
        Result, Store,
        time::{format_timestamp, parse_timestamp},
    },
};
use jiff::Timestamp;

/// Something a saved standup reported as done in one work item
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandupReport {
    /// When the standup that reported it was drafted
    pub drafted_at: Timestamp,
    pub thread: ThreadId,
    pub detail: String,
}

impl Store {
    /// Load the standup the user saved last, if any
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails or the stored time is malformed.
    pub async fn load_standup(&self) -> Result<Option<SavedStandup>> {
        let row = sqlx::query!(
            r#"
            SELECT
                id,
                text AS "text!",
                saved_at AS "saved_at!"
            FROM
                standups
            WHERE
                saved_at IS NOT NULL
            ORDER BY
                saved_at DESC,
                id DESC
            LIMIT
                1
            "#
        )
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            Ok(SavedStandup {
                id: StandupId(row.id),
                text: row.text,
                saved_at: parse_timestamp("standups.saved_at", &row.saved_at)?,
            })
        })
        .transpose()
    }

    /// Record a draft made at `drafted_at` and what it reports as done, in
    /// place of any draft that was never saved
    ///
    /// # Errors
    ///
    /// Returns an error if a database write or the transaction fails.
    pub async fn record_standup_draft<'a>(
        &self,
        drafted_at: Timestamp,
        reports: impl IntoIterator<Item = (&'a ThreadId, &'a str)>,
    ) -> Result<StandupId> {
        let drafted_at = format_timestamp(drafted_at);
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let id = sqlx::query_scalar!(
            r#"
            INSERT INTO
                standups (drafted_at)
            VALUES
                (?1)
            RETURNING
                id
            "#,
            drafted_at,
        )
        .fetch_one(&mut *tx)
        .await?;
        // Deleting after the insert keeps a replaced draft's id from being
        // handed out again while a client may still hold it.
        sqlx::query!(
            r#"
            DELETE FROM
                standups
            WHERE
                saved_at IS NULL
                AND id <> ?1
            "#,
            id,
        )
        .execute(&mut *tx)
        .await?;
        for (thread, detail) in reports {
            let thread = thread.as_str();
            sqlx::query!(
                r#"
                INSERT INTO
                    standup_reports (standup_id, thread_id, detail)
                VALUES
                    (?1, ?2, ?3) ON CONFLICT DO NOTHING
                "#,
                id,
                thread,
                detail,
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(StandupId(id))
    }

    /// Save `text` as the standup drafted as `id`, keeping the ones saved
    /// before. A draft that a newer one replaced is saved as a standup of
    /// its own, without what it reported.
    ///
    /// # Errors
    ///
    /// Returns an error if a database write or the transaction fails.
    pub async fn save_standup(
        &self,
        id: StandupId,
        text: &str,
        saved_at: Timestamp,
    ) -> Result<SavedStandup> {
        let stored_at = format_timestamp(saved_at);
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let updated = sqlx::query!(
            r#"
            UPDATE
                standups
            SET
                text = ?2,
                saved_at = ?3
            WHERE
                id = ?1
            "#,
            id.0,
            text,
            stored_at,
        )
        .execute(&mut *tx)
        .await?;
        let id = if updated.rows_affected() > 0 {
            id.0
        } else {
            sqlx::query_scalar!(
                r#"
                INSERT INTO
                    standups (drafted_at, text, saved_at)
                VALUES
                    (?2, ?1, ?2)
                RETURNING
                    id
                "#,
                text,
                stored_at,
            )
            .fetch_one(&mut *tx)
            .await?
        };
        tx.commit().await?;
        Ok(SavedStandup {
            id: StandupId(id),
            text: text.to_owned(),
            saved_at,
        })
    }

    /// Load what every saved standup reported as done, oldest standup first
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails or a stored time is malformed.
    pub async fn standup_reports(&self) -> Result<Vec<StandupReport>> {
        let rows = sqlx::query!(
            r#"
            SELECT
                standups.drafted_at,
                standup_reports.thread_id,
                standup_reports.detail
            FROM
                standup_reports
                JOIN standups ON standups.id = standup_reports.standup_id
            WHERE
                standups.saved_at IS NOT NULL
            ORDER BY
                standups.drafted_at ASC,
                standup_reports.thread_id ASC,
                standup_reports.detail ASC
            "#
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(StandupReport {
                    drafted_at: parse_timestamp("standups.drafted_at", &row.drafted_at)?,
                    thread: ThreadId::from_stored(row.thread_id),
                    detail: row.detail,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::open_temp_store;
    use claims::{assert_ok, assert_ok_eq, assert_some};

    fn at(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    fn thread(id: &str) -> ThreadId {
        ThreadId::from_stored(id.to_owned())
    }

    #[tokio::test]
    async fn saved_standups_are_kept_and_the_last_one_survives_a_restart() {
        let db = open_temp_store().await;
        assert_ok_eq!(db.store.load_standup().await, None);

        let first = assert_ok!(
            db.store
                .record_standup_draft(at("2026-12-10T07:20:00Z"), [])
                .await
        );
        let first = assert_ok!(
            db.store
                .save_standup(first, "1. Shipped", at("2026-12-10T07:30:00Z"))
                .await
        );
        let second = assert_ok!(
            db.store
                .record_standup_draft(at("2026-12-14T07:40:00Z"), [])
                .await
        );
        let second = assert_ok!(
            db.store
                .save_standup(second, "1. Tests", at("2026-12-14T07:45:00Z"))
                .await
        );
        assert_ne!(first.id, second.id);
        let edited = assert_ok!(
            db.store
                .save_standup(first.id, "1. Shipped it", at("2026-12-10T07:35:00Z"))
                .await
        );
        assert_eq!(edited.id, first.id);
        db.store.close().await;

        let reopened = assert_ok!(Store::open(&db.path).await);
        assert_ok_eq!(reopened.load_standup().await, Some(second));
        let texts = assert_ok!(
            sqlx::query_scalar!(
                r#"
                SELECT
                    text
                FROM
                    standups
                ORDER BY
                    id ASC
                "#
            )
            .fetch_all(&reopened.pool)
            .await
        );
        assert_eq!(
            texts,
            [
                Some("1. Shipped it".to_owned()),
                Some("1. Tests".to_owned())
            ]
        );
    }

    #[tokio::test]
    async fn only_saved_standups_report_what_they_covered() {
        let db = open_temp_store().await;
        let (export, import) = (thread("ticket:APP-1"), thread("ticket:APP-2"));
        let drafted_at = at("2026-12-10T07:20:00Z");
        let saved = assert_ok!(
            db.store
                .record_standup_draft(
                    drafted_at,
                    [(&export, "My pull request was merged: Export")],
                )
                .await
        );
        assert_ok_eq!(db.store.standup_reports().await, []);

        assert_ok!(
            db.store
                .save_standup(saved, "1. Shipped the export", at("2026-12-10T07:30:00Z"))
                .await
        );
        let replaced = assert_ok!(
            db.store
                .record_standup_draft(
                    at("2026-12-14T07:00:00Z"),
                    [(&import, "Thread marked settled")],
                )
                .await
        );
        let shown = assert_ok!(
            db.store
                .record_standup_draft(
                    at("2026-12-14T07:10:00Z"),
                    [(&import, "Thread marked settled")],
                )
                .await
        );
        assert_ne!(replaced, shown, "a client may still hold the replaced id");

        assert_ok_eq!(
            db.store.standup_reports().await,
            [StandupReport {
                drafted_at,
                thread: export,
                detail: "My pull request was merged: Export".to_owned(),
            }]
        );
        let unsaved = assert_ok!(
            sqlx::query_scalar!(
                r#"
                SELECT
                    count(*)
                FROM
                    standups
                WHERE
                    saved_at IS NULL
                "#
            )
            .fetch_one(&db.store.pool)
            .await
        );
        assert_eq!(unsaved, 1, "the next draft replaces an unsaved one");
    }

    #[tokio::test]
    async fn a_replaced_draft_is_still_saved() {
        let db = open_temp_store().await;
        let replaced = assert_ok!(
            db.store
                .record_standup_draft(at("2026-12-14T07:00:00Z"), [])
                .await
        );
        let shown = assert_ok!(
            db.store
                .record_standup_draft(at("2026-12-14T07:10:00Z"), [])
                .await
        );
        let saved = assert_ok!(
            db.store
                .save_standup(replaced, "1. Shipped", at("2026-12-14T07:20:00Z"))
                .await
        );
        assert_ne!(saved.id, shown);
        assert_eq!(
            assert_some!(assert_ok!(db.store.load_standup().await)),
            saved
        );
    }
}
