use crate::{
    api::{SavedStandup, StandupId, StandupPeriod},
    store::{
        Result, Store,
        time::{format_timestamp, parse_timestamp},
    },
};
use jiff::{RoundMode, SignedDuration, Timestamp, TimestampRound, Unit};

/// How long a draft that was never saved is kept. Until then it can still be
/// saved with what it reported, from a window that shows it after another
/// draft was made.
const UNSAVED_DRAFT_KEPT: SignedDuration = SignedDuration::from_hours(24);

/// When a saved standup was drafted, and the meeting it was for
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldStandup {
    pub drafted_at: Timestamp,
    pub meeting_at: Timestamp,
}

impl HeldStandup {
    /// Where its report stopped, down to the minute. A draft made before the
    /// meeting misses what was finished between the two.
    #[must_use]
    pub fn covered_until(self) -> Timestamp {
        let until = self.drafted_at.min(self.meeting_at);
        let minute = TimestampRound::new()
            .smallest(Unit::Minute)
            .mode(RoundMode::Floor);
        until.round(minute).unwrap_or(until)
    }
}

/// Something a saved standup reported as done
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandupReport {
    /// The standup that reported it
    pub standup: HeldStandup,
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
                saved_at AS "saved_at!",
                covered_from,
                meeting_at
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
                period: parse_period(row.covered_from, row.meeting_at)?,
            })
        })
        .transpose()
    }

    /// Load every saved standup whose meeting is known, in no set order
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails or a stored time is malformed.
    pub async fn held_standups(&self) -> Result<Vec<HeldStandup>> {
        let rows = sqlx::query!(
            r#"
            SELECT
                drafted_at,
                meeting_at AS "meeting_at!"
            FROM
                standups
            WHERE
                saved_at IS NOT NULL
                AND meeting_at IS NOT NULL
            "#
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| parse_held(&row.drafted_at, &row.meeting_at))
            .collect()
    }

    /// Record a draft made at `drafted_at` for `period` and the `evidence` of
    /// what it reports as done. Drafts that were never saved are dropped once
    /// they are a day older than this one.
    ///
    /// # Errors
    ///
    /// Returns an error if a database write or the transaction fails.
    pub async fn record_standup_draft<'a>(
        &self,
        drafted_at: Timestamp,
        period: StandupPeriod,
        evidence: impl IntoIterator<Item = &'a str>,
    ) -> Result<StandupId> {
        let stale_at = drafted_at
            .checked_sub(UNSAVED_DRAFT_KEPT)
            .unwrap_or(Timestamp::MIN);
        let (drafted_at, stale_at) = (format_timestamp(drafted_at), format_timestamp(stale_at));
        let (from, to) = (format_timestamp(period.from), format_timestamp(period.to));
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let id = sqlx::query_scalar!(
            r#"
            INSERT INTO
                standups (drafted_at, covered_from, meeting_at)
            VALUES
                (?1, ?2, ?3)
            RETURNING
                id
            "#,
            drafted_at,
            from,
            to,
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
    /// before. A draft dropped for its age is saved without its period or
    /// what it reported, so it hides no work from later drafts.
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
            RETURNING
                covered_from,
                meeting_at
            "#,
            id.0,
            text,
            stored_at,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let (id, period) = if let Some(row) = updated {
            (id.0, parse_period(row.covered_from, row.meeting_at)?)
        } else {
            let id = sqlx::query_scalar!(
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
            .await?;
            (id, None)
        };
        tx.commit().await?;
        Ok(SavedStandup {
            id: StandupId(id),
            text: text.to_owned(),
            saved_at,
            period,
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
                standups.meeting_at AS "meeting_at!",
                standup_reports.evidence
            FROM
                standup_reports
                JOIN standups ON standups.id = standup_reports.standup_id
            WHERE
                standups.saved_at IS NOT NULL
                AND standups.meeting_at IS NOT NULL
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
                    standup: parse_held(&row.drafted_at, &row.meeting_at)?,
                    evidence: row.evidence,
                })
            })
            .collect()
    }
}

fn parse_held(drafted_at: &str, meeting_at: &str) -> Result<HeldStandup> {
    Ok(HeldStandup {
        drafted_at: parse_timestamp("standups.drafted_at", drafted_at)?,
        meeting_at: parse_timestamp("standups.meeting_at", meeting_at)?,
    })
}

fn parse_period(from: Option<String>, to: Option<String>) -> Result<Option<StandupPeriod>> {
    from.zip(to)
        .map(|(from, to)| {
            Ok(StandupPeriod {
                from: parse_timestamp("standups.covered_from", &from)?,
                to: parse_timestamp("standups.meeting_at", &to)?,
            })
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{open_temp_store, ts as at};
    use claims::{assert_ok, assert_ok_eq, assert_some_eq};
    use rstest::rstest;

    const MERGE: &str = "pr:studio/app#42 merged";
    const NOTE: &str = "settled:note:1";

    fn period() -> StandupPeriod {
        StandupPeriod {
            from: at("2026-12-10T08:00:00Z"),
            to: at("2026-12-14T08:00:00Z"),
        }
    }

    fn held(drafted_at: Timestamp) -> HeldStandup {
        HeldStandup {
            drafted_at,
            meeting_at: period().to,
        }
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
                .record_standup_draft(at("2026-12-10T07:20:00Z"), period(), [])
                .await
        );
        let first = assert_ok!(
            db.store
                .save_standup(first, "1. Shipped", at("2026-12-10T07:30:00Z"))
                .await
        );
        let second = assert_ok!(
            db.store
                .record_standup_draft(at("2026-12-14T07:40:00Z"), period(), [])
                .await
        );
        let second = assert_ok!(
            db.store
                .save_standup(second, "1. Tests", at("2026-12-14T07:45:00Z"))
                .await
        );
        assert_ne!(first.id, second.id);
        assert_eq!(second.period, Some(period()));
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
        let saved = assert_ok!(
            db.store
                .record_standup_draft(drafted_at, period(), [MERGE])
                .await
        );
        assert_ok_eq!(db.store.standup_reports().await, []);

        assert_ok!(
            db.store
                .save_standup(saved, "1. Shipped the export", at("2026-12-10T07:30:00Z"))
                .await
        );
        let dropped = assert_ok!(
            db.store
                .record_standup_draft(at("2026-12-13T07:10:00Z"), period(), [NOTE])
                .await
        );
        let shown = assert_ok!(
            db.store
                .record_standup_draft(at("2026-12-14T07:10:00Z"), period(), [NOTE])
                .await
        );
        assert_ne!(dropped, shown, "a client may still hold the dropped id");

        assert_ok_eq!(
            db.store.standup_reports().await,
            [StandupReport {
                standup: held(drafted_at),
                evidence: MERGE.to_owned(),
            }]
        );
        assert_eq!(unsaved(&db.store).await, 1, "a day-old draft is dropped");
        let dropped_reports = assert_ok!(
            sqlx::query_scalar!(
                r#"
                SELECT
                    count(*)
                FROM
                    standup_reports
                WHERE
                    standup_id = ?1
                "#,
                dropped.0,
            )
            .fetch_one(&db.store.pool)
            .await
        );
        assert_eq!(
            dropped_reports, 0,
            "foreign keys cascade the dropped draft's reports"
        );
    }

    #[tokio::test]
    async fn a_draft_keeps_its_reports_while_others_are_drafted() {
        let db = open_temp_store().await;
        let drafted_at = at("2026-12-14T07:10:00Z");
        let shown = assert_ok!(
            db.store
                .record_standup_draft(drafted_at, period(), [MERGE])
                .await
        );
        // An earlier request that finished late, and a draft in another window
        for other in ["2026-12-14T07:00:00Z", "2026-12-14T07:15:00Z"] {
            assert_ok!(
                db.store
                    .record_standup_draft(at(other), period(), [NOTE])
                    .await
            );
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
                standup: held(drafted_at),
                evidence: MERGE.to_owned(),
            }]
        );
    }

    #[tokio::test]
    async fn a_dropped_draft_is_still_saved() {
        let db = open_temp_store().await;
        let dropped = assert_ok!(
            db.store
                .record_standup_draft(at("2026-12-13T07:00:00Z"), period(), [MERGE])
                .await
        );
        let shown = assert_ok!(
            db.store
                .record_standup_draft(at("2026-12-14T07:10:00Z"), period(), [])
                .await
        );
        let saved = assert_ok!(
            db.store
                .save_standup(dropped, "1. Shipped", at("2026-12-14T07:20:00Z"))
                .await
        );
        assert_ne!(saved.id, shown);
        assert_eq!(saved.period, None);
        assert_ok_eq!(db.store.held_standups().await, []);
        assert_some_eq!(assert_ok!(db.store.load_standup().await), saved);
        assert_ok_eq!(db.store.standup_reports().await, []);
    }

    #[rstest]
    #[case::drafted_before_the_meeting("2026-12-14T07:10:42Z", "2026-12-14T07:10:00Z")]
    #[case::drafted_after_the_meeting("2026-12-14T09:00:00Z", "2026-12-14T08:00:00Z")]
    fn a_standup_covers_work_until_its_draft_or_its_meeting(
        #[case] drafted_at: &str,
        #[case] expected: &str,
    ) {
        assert_eq!(held(at(drafted_at)).covered_until(), at(expected));
    }
}
