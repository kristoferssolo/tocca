use crate::{
    domain::{Placement, ThreadId},
    store::{
        Result, Store,
        time::{format_timestamp, parse_timestamp},
    },
};
use sqlx::SqliteExecutor;
use std::collections::HashMap;

impl Store {
    /// Set or overwrite the [`Placement`] of the context with `context_key`
    ///
    /// # Errors
    ///
    /// Returns an error if the database write fails.
    pub async fn set_placement(&self, context_key: &str, placement: &Placement) -> Result<()> {
        let thread_id = placement.target.as_ref().map(ThreadId::as_str);
        let added_at = placement.added_at.map(format_timestamp);
        sqlx::query!(
            r#"
            INSERT INTO
                placements (context_key, thread_id, added_at)
            VALUES
                (?1, ?2, ?3) ON CONFLICT (context_key) DO
            UPDATE
            SET
                thread_id = excluded.thread_id,
                added_at = excluded.added_at
            "#,
            context_key,
            thread_id,
            added_at,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Clear the [`Placement`] of `context_key`, returning whether one existed
    ///
    /// # Errors
    ///
    /// Returns an error if the database delete fails.
    pub async fn clear_placement(&self, context_key: &str) -> Result<bool> {
        let outcome = sqlx::query!(
            r#"
            DELETE FROM
                placements
            WHERE
                context_key = ?1
            "#,
            context_key,
        )
        .execute(&self.pool)
        .await?;
        Ok(outcome.rows_affected() > 0)
    }

    /// Load every stored [`Placement`] keyed by context key
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails or a stored time is malformed.
    pub async fn load_placements(&self) -> Result<HashMap<String, Placement>> {
        Self::load_placements_with(&self.pool).await
    }

    pub(super) async fn load_placements_with<'e, E>(
        executor: E,
    ) -> Result<HashMap<String, Placement>>
    where
        E: SqliteExecutor<'e>,
    {
        let rows = sqlx::query!(
            r#"
            SELECT
                context_key,
                thread_id,
                added_at
            FROM
                placements
            "#
        )
        .fetch_all(executor)
        .await?;
        let mut placements = HashMap::with_capacity(rows.len());
        for row in rows {
            let added_at = row
                .added_at
                .as_deref()
                .map(|raw| parse_timestamp("placements.added_at", raw))
                .transpose()?;
            placements.insert(
                row.context_key,
                Placement {
                    target: row.thread_id.map(ThreadId::from_stored),
                    added_at,
                },
            );
        }
        Ok(placements)
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        domain::{Placement, ThreadId},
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

    #[rstest]
    #[tokio::test]
    async fn sets_overwrites_and_clears_placements(#[future] db: TempStore) {
        let db = db.await;
        let added_at: Timestamp = assert_ok!("2026-12-14T12:00:00.25Z".parse());
        let into_ops = Placement {
            target: Some(ThreadId::from_stored("ticket:OPS-7".to_owned())),
            added_at: None,
        };
        let added = Placement {
            target: Some(ThreadId::from_stored("ticket:OPS-7".to_owned())),
            added_at: Some(added_at),
        };
        let own = Placement {
            target: None,
            added_at: None,
        };

        assert_ok!(db.store.set_placement("slack:D1/1.0", &into_ops).await);
        assert_ok!(db.store.set_placement("ticket:WEB-3", &added).await);
        assert_ok!(db.store.set_placement("slack:D1/1.0", &own).await);
        assert_eq!(
            assert_ok!(db.store.load_placements().await),
            HashMap::from([
                ("slack:D1/1.0".to_owned(), own),
                ("ticket:WEB-3".to_owned(), added.clone()),
            ])
        );

        assert_ok_eq!(db.store.clear_placement("slack:D1/1.0").await, true);
        assert_ok_eq!(db.store.clear_placement("slack:D1/1.0").await, false);
        assert_eq!(
            assert_ok!(db.store.load_placements().await),
            HashMap::from([("ticket:WEB-3".to_owned(), added)])
        );
    }
}
