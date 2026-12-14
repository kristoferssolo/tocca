use crate::{
    domain::{Context, Placement, ThreadId},
    store::{
        Result, Source, Store,
        contexts::{replace_contexts_in_tx, serialize_snapshot},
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
        Self::set_placement_with(&self.pool, context_key, placement).await
    }

    /// Set the [`Placement`] of a ticket the user added and replace the cached
    /// Jira contexts with `jira`, which holds that ticket, in one transaction,
    /// so a failure keeps neither
    ///
    /// # Errors
    ///
    /// Returns an error if a context does not belong to Jira, if JSON
    /// serialization fails, or if the database transaction fails.
    pub async fn add_ticket_placement(
        &self,
        context_key: &str,
        placement: &Placement,
        jira: &[Context],
    ) -> Result<()> {
        let batch_json = serialize_snapshot(Source::Jira, jira)?;
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        Self::set_placement_with(&mut *tx, context_key, placement).await?;
        replace_contexts_in_tx(&mut tx, Source::Jira.as_str(), batch_json.as_deref()).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn set_placement_with<'e, E>(
        executor: E,
        context_key: &str,
        placement: &Placement,
    ) -> Result<()>
    where
        E: SqliteExecutor<'e>,
    {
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
        .execute(executor)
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
        domain::{
            Context, Discussion, Placement, Relations, StatusCategory, ThreadId, Ticket, TicketKey,
        },
        store::{Source, TempStore, open_temp_store},
    };
    use claims::{assert_err, assert_ok, assert_ok_eq, assert_some};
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

    fn ticket(key: &str) -> Context {
        Context::Ticket(Ticket {
            key: assert_some!(TicketKey::parse(key)),
            summary: format!("About {key}"),
            status: "To Do".to_owned(),
            category: StatusCategory::ToDo,
            url: format!("https://jira.example.test/browse/{key}"),
            updated_at: assert_ok!("2026-12-14T12:00:00Z".parse()),
            discussion: Discussion::default(),
            relations: Relations::default(),
            not_mine: true,
            unavailable: None,
        })
    }

    #[rstest]
    #[tokio::test]
    async fn an_added_ticket_keeps_its_placement_and_ticket_together(#[future] db: TempStore) {
        let db = db.await;
        let cached = [ticket("OPS-7")];
        assert_ok!(db.store.replace_contexts(Source::Jira, &cached).await);
        let placement = Placement {
            target: Some(ThreadId::from_stored("ticket:OPS-7".to_owned())),
            added_at: Some(assert_ok!("2026-12-14T12:30:00Z".parse())),
        };

        // The same ticket twice fails inside the transaction, after the
        // placement is written
        let twice = [ticket("OPS-7"), ticket("WEB-3"), ticket("WEB-3")];
        assert_err!(
            db.store
                .add_ticket_placement("ticket:WEB-3", &placement, &twice)
                .await
        );
        assert_ok_eq!(db.store.load_placements().await, HashMap::new());
        assert_ok_eq!(db.store.load_contexts().await, cached.to_vec());

        let added = [ticket("OPS-7"), ticket("WEB-3")];
        assert_ok!(
            db.store
                .add_ticket_placement("ticket:WEB-3", &placement, &added)
                .await
        );
        assert_ok_eq!(
            db.store.load_placements().await,
            HashMap::from([("ticket:WEB-3".to_owned(), placement)])
        );
        assert_ok_eq!(db.store.load_contexts().await, added.to_vec());
    }
}
