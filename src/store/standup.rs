use crate::{
    api::{SavedStandup, StandupId},
    store::{
        Result, Store,
        time::{format_timestamp, parse_timestamp},
    },
};
use jiff::{SignedDuration, Timestamp};

/// How long a draft that was never saved is kept. Until then it can still be
/// saved with what it reported, from a window that shows it after another
/// draft was made.
const UNSAVED_DRAFT_KEPT: SignedDuration = SignedDuration::from_hours(24);

/// Something a saved standup reported as done
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandupReport {
    /// When the standup that reported it was drafted
    pub drafted_at: Timestamp,
    /// The pull request, ticket, message, or work item that showed it
    pub evidence: String,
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

    /// Record a draft made at `drafted_at` and the `evidence` of what it
    /// reports as done. Drafts that were never saved are dropped once they
    /// are a day older than this one.
    ///
    /// # Errors
    ///
    /// Returns an error if a database write or the transaction fails.
    pub async fn record_standup_draft<'a>(
        &self,
        drafted_at: Timestamp,
        evidence: impl IntoIterator<Item = &'a str>,
    ) -> Result<StandupId> {
        let stale_at = drafted_at
            .checked_sub(UNSAVED_DRAFT_KEPT)
            .unwrap_or(Timestamp::MIN);
        let (drafted_at, stale_at) = (format_timestamp(drafted_at), format_timestamp(stale_at));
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
        // Deleting after the insert keeps a dropped draft's id from being
        // handed out again while a client may still hold it.
        sqlx::query!(
            r#"
            DELETE FROM
                standups
            WHERE
                saved_at IS NULL
                AND drafted_at <= ?1
            "#,
            stale_at,
        )
        .execute(&mut *tx)
        .await?;
        for evidence in evidence {
            sqlx::query!(
                r#"
                INSERT INTO
                    standup_reports (standup_id, evidence)
                VALUES
                    (?1, ?2) ON CONFLICT DO NOTHING
                "#,
                id,
                evidence,
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(StandupId(id))
    }

    /// Save `text` as the standup drafted as `id`, keeping the ones saved
    /// before. A draft dropped for its age is saved as a standup of its
    /// own, without what it reported.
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
                standup_reports.evidence
            FROM
                standup_reports
                JOIN standups ON standups.id = standup_reports.standup_id
            WHERE
                standups.saved_at IS NOT NULL
            ORDER BY
                standups.drafted_at ASC,
                standup_reports.evidence ASC
            "#
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(StandupReport {
                    drafted_at: parse_timestamp("standups.drafted_at", &row.drafted_at)?,
                    evidence: row.evidence,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::open_temp_store;
    use claims::{assert_ok, assert_ok_eq, assert_some_eq};

    const MERGE: &str = "pr:studio/app#42 merged";
    const NOTE: &str = "settled:note:1";

    fn at(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    async fn unsaved(store: &Store) -> i64 {
        assert_ok!(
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
            .fetch_one(&store.pool)
            .await
        )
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
        let drafted_at = at("2026-12-10T07:20:00Z");
        let saved = assert_ok!(db.store.record_standup_draft(drafted_at, [MERGE]).await);
        assert_ok_eq!(db.store.standup_reports().await, []);

        assert_ok!(
            db.store
                .save_standup(saved, "1. Shipped the export", at("2026-12-10T07:30:00Z"))
                .await
        );
        let dropped = assert_ok!(
            db.store
                .record_standup_draft(at("2026-12-13T07:10:00Z"), [NOTE])
                .await
        );
        let shown = assert_ok!(
            db.store
                .record_standup_draft(at("2026-12-14T07:10:00Z"), [NOTE])
                .await
        );
        assert_ne!(dropped, shown, "a client may still hold the dropped id");

        assert_ok_eq!(
            db.store.standup_reports().await,
            [StandupReport {
                drafted_at,
                evidence: MERGE.to_owned(),
            }]
        );
        assert_eq!(unsaved(&db.store).await, 1, "a day-old draft is dropped");
    }

    #[tokio::test]
    async fn a_draft_keeps_its_reports_while_others_are_drafted() {
        let db = open_temp_store().await;
        let drafted_at = at("2026-12-14T07:10:00Z");
        let shown = assert_ok!(db.store.record_standup_draft(drafted_at, [MERGE]).await);
        // An earlier request that finished late, and a draft in another window
        for other in ["2026-12-14T07:00:00Z", "2026-12-14T07:15:00Z"] {
            assert_ok!(db.store.record_standup_draft(at(other), [NOTE]).await);
        }

        let saved = assert_ok!(
            db.store
                .save_standup(shown, "1. Shipped", at("2026-12-14T07:20:00Z"))
                .await
        );
        assert_eq!(saved.id, shown);
        assert_ok_eq!(
            db.store.standup_reports().await,
            [StandupReport {
                drafted_at,
                evidence: MERGE.to_owned(),
            }]
        );
    }

    #[tokio::test]
    async fn a_dropped_draft_is_still_saved() {
        let db = open_temp_store().await;
        let dropped = assert_ok!(
            db.store
                .record_standup_draft(at("2026-12-13T07:00:00Z"), [MERGE])
                .await
        );
        let shown = assert_ok!(
            db.store
                .record_standup_draft(at("2026-12-14T07:10:00Z"), [])
                .await
        );
        let saved = assert_ok!(
            db.store
                .save_standup(dropped, "1. Shipped", at("2026-12-14T07:20:00Z"))
                .await
        );
        assert_ne!(saved.id, shown);
        assert_some_eq!(assert_ok!(db.store.load_standup().await), saved);
        assert_ok_eq!(db.store.standup_reports().await, []);
    }
}
