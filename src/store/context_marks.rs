use crate::{
    domain::ContextMark,
    store::{
        Result, Store, StoreError,
        time::{format_timestamp, parse_timestamp},
    },
};
use sqlx::SqliteExecutor;
use std::{collections::HashMap, str::FromStr};

impl Store {
    /// Set or overwrite the [`ContextMark`] of the context with `context_key`
    ///
    /// # Errors
    ///
    /// Returns an error if the database write fails.
    pub async fn set_context_mark(&self, context_key: &str, mark: ContextMark) -> Result<()> {
        Self::set_context_mark_with(&self.pool, context_key, mark).await
    }

    /// Set or overwrite multiple [`ContextMark`] entries in one transaction
    ///
    /// # Errors
    ///
    /// Returns an error if any database write or transaction commit fails.
    pub async fn set_context_marks(&self, marks: &[(String, ContextMark)]) -> Result<()> {
        match marks {
            [] => Ok(()),
            [(key, mark)] => self.set_context_mark(key, *mark).await,
            _ => {
                let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
                for (key, mark) in marks {
                    Self::set_context_mark_with(&mut *tx, key, *mark).await?;
                }
                tx.commit().await?;
                Ok(())
            }
        }
    }

    async fn set_context_mark_with<'e, E>(
        executor: E,
        context_key: &str,
        mark: ContextMark,
    ) -> Result<()>
    where
        E: SqliteExecutor<'e>,
    {
        let status: &'static str = mark.status.into();
        let auto_turn: &'static str = mark.auto.into();
        let marked_at = format_timestamp(mark.at);
        sqlx::query!(
            r#"
            INSERT INTO
                context_marks (context_key, STATUS, auto_turn, marked_at)
            VALUES
                (?1, ?2, ?3, ?4) ON CONFLICT (context_key) DO
            UPDATE
            SET
                STATUS = excluded.status,
                auto_turn = excluded.auto_turn,
                marked_at = excluded.marked_at
            "#,
            context_key,
            status,
            auto_turn,
            marked_at,
        )
        .execute(executor)
        .await?;
        Ok(())
    }

    /// Clear the [`ContextMark`] of `context_key`, returning whether one existed
    ///
    /// # Errors
    ///
    /// Returns an error if the database delete fails.
    pub async fn clear_context_mark(&self, context_key: &str) -> Result<bool> {
        Self::clear_context_mark_with(&self.pool, context_key).await
    }

    /// Clear multiple [`ContextMark`] entries in one transaction
    ///
    /// # Errors
    ///
    /// Returns an error if any database delete or transaction commit fails.
    pub async fn clear_context_marks(&self, keys: &[String]) -> Result<()> {
        match keys {
            [] => Ok(()),
            [key] => {
                self.clear_context_mark(key).await?;
                Ok(())
            }
            _ => {
                let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
                for key in keys {
                    Self::clear_context_mark_with(&mut *tx, key).await?;
                }
                tx.commit().await?;
                Ok(())
            }
        }
    }

    async fn clear_context_mark_with<'e, E>(executor: E, context_key: &str) -> Result<bool>
    where
        E: SqliteExecutor<'e>,
    {
        let outcome = sqlx::query!(
            r#"
            DELETE FROM
                context_marks
            WHERE
                context_key = ?1
            "#,
            context_key,
        )
        .execute(executor)
        .await?;
        Ok(outcome.rows_affected() > 0)
    }

    /// Load every stored [`ContextMark`] keyed by context key
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails or a stored row is malformed.
    pub async fn load_context_marks(&self) -> Result<HashMap<String, ContextMark>> {
        Self::load_context_marks_with(&self.pool).await
    }

    pub(super) async fn load_context_marks_with<'e, E>(
        executor: E,
    ) -> Result<HashMap<String, ContextMark>>
    where
        E: SqliteExecutor<'e>,
    {
        let rows = sqlx::query!(
            r#"
            SELECT
                context_key,
                STATUS,
                auto_turn,
                marked_at
            FROM
                context_marks
            "#
        )
        .fetch_all(executor)
        .await?;
        let mut marks = HashMap::with_capacity(rows.len());
        for row in rows {
            let mark = ContextMark {
                status: decode_kind(&row.status)?,
                auto: decode_kind(&row.auto_turn)?,
                at: parse_timestamp("context_marks.marked_at", &row.marked_at)?,
            };
            marks.insert(row.context_key, mark);
        }
        Ok(marks)
    }
}

fn decode_kind<T: FromStr>(raw: &str) -> Result<T> {
    raw.parse().map_err(|_| StoreError::InvalidStoredMarkKind {
        kind: raw.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{ContextStatus, Turn},
        store::{TempStore, open_temp_store},
    };
    use claims::{assert_err, assert_ok, assert_ok_eq};
    use jiff::Timestamp;
    use rstest::{fixture, rstest};

    #[fixture]
    async fn db() -> TempStore {
        open_temp_store().await
    }

    fn mark(status: ContextStatus, auto: Turn, at: &str) -> ContextMark {
        let at: Timestamp = assert_ok!(at.parse());
        ContextMark { status, auto, at }
    }

    #[rstest]
    #[tokio::test]
    async fn sets_overwrites_and_clears_context_marks(#[future] db: TempStore) {
        let db = db.await;
        let waiting = mark(ContextStatus::Waiting, Turn::Done, "2026-12-14T09:00:00Z");
        let done = mark(ContextStatus::Done, Turn::Mine, "2026-12-14T10:00:00.5Z");
        let review = mark(ContextStatus::NeedsReply, Turn::New, "2026-12-14T11:00:00Z");

        assert_ok!(db.store.set_context_mark("slack:C1/1.0", waiting).await);
        assert_ok!(db.store.set_context_mark("pr:acme/api#7", review).await);
        assert_ok!(db.store.set_context_mark("slack:C1/1.0", done).await);
        assert_eq!(
            assert_ok!(db.store.load_context_marks().await),
            HashMap::from([
                ("slack:C1/1.0".to_owned(), done),
                ("pr:acme/api#7".to_owned(), review),
            ])
        );

        assert_ok_eq!(db.store.clear_context_mark("slack:C1/1.0").await, true);
        assert_ok_eq!(db.store.clear_context_mark("slack:C1/1.0").await, false);
        assert_eq!(
            assert_ok!(db.store.load_context_marks().await),
            HashMap::from([("pr:acme/api#7".to_owned(), review)])
        );
    }

    #[rstest]
    #[case::needs_reply("needs_reply", ContextStatus::NeedsReply)]
    #[case::waiting("waiting", ContextStatus::Waiting)]
    #[case::done("done", ContextStatus::Done)]
    fn round_trips_context_status_strings(#[case] raw: &str, #[case] expected: ContextStatus) {
        assert_eq!(<&'static str>::from(expected), raw);
        assert_ok_eq!(decode_kind::<ContextStatus>(raw), expected);
    }

    #[rstest]
    #[case::mine("mine", Turn::Mine)]
    #[case::new("new", Turn::New)]
    #[case::theirs("theirs", Turn::Theirs)]
    #[case::done("done", Turn::Done)]
    fn round_trips_turn_strings(#[case] raw: &str, #[case] expected: Turn) {
        assert_eq!(<&'static str>::from(expected), raw);
        assert_ok_eq!(decode_kind::<Turn>(raw), expected);
    }

    #[test]
    fn rejects_unknown_stored_values() {
        assert_err!(decode_kind::<ContextStatus>("archived"));
        assert_err!(decode_kind::<Turn>("someday"));
    }
}
