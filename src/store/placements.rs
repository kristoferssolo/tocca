use crate::{
    domain::{Context, Placement, ThreadId},
    store::{
        Result, Source, Store,
        contexts::{replace_contexts_in_tx, serialize_snapshot},
        time::{format_timestamp, parse_timestamp},
    },
};
use sqlx::{SqliteConnection, SqliteExecutor};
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
        let rows = serialize_snapshot(Source::Jira, jira)?;
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        Self::set_placement_with(&mut *tx, context_key, placement).await?;
        replace_contexts_in_tx(&mut tx, Source::Jira.as_str(), &rows).await?;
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

    pub(super) async fn load_placements_with(
        conn: &mut SqliteConnection,
    ) -> Result<HashMap<String, Placement>> {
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
        .fetch_all(conn)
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
        domain::{Context, Placement, StatusCategory, ThreadId, TicketKey},
        fixtures::builders,
        store::{Source, open_temp_store, ts},
    };
    use claims::{assert_err, assert_ok, assert_ok_eq, assert_some};
    use std::collections::HashMap;

    #[tokio::test]
    async fn sets_overwrites_and_clears_placements() {
        let db = open_temp_store().await;
        let added_at = ts("2026-12-14T12:00:00.25Z");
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
            db.store.saved().await.placements,
            HashMap::from([
                ("slack:D1/1.0".to_owned(), own),
                ("ticket:WEB-3".to_owned(), added.clone()),
            ])
        );

        assert_ok_eq!(db.store.clear_placement("slack:D1/1.0").await, true);
        assert_ok_eq!(db.store.clear_placement("slack:D1/1.0").await, false);
        assert_eq!(
            db.store.saved().await.placements,
            HashMap::from([("ticket:WEB-3".to_owned(), added)])
        );
    }

    fn ticket(key: &str) -> Context {
        let mut context = builders::ticket(
            &assert_some!(TicketKey::parse(key)),
            &format!("About {key}"),
            ("To Do", StatusCategory::ToDo),
            ts("2026-12-14T12:00:00Z"),
        );
        if let Context::Ticket(ticket) = &mut context {
            ticket.not_mine = true;
        }
        context
    }

    #[tokio::test]
    async fn an_added_ticket_keeps_its_placement_and_ticket_together() {
        let db = open_temp_store().await;
        let cached = [ticket("OPS-7")];
        assert_ok!(
            db.store
                .save_sync_snapshot(Source::Jira, &cached, ts("2026-12-14T12:00:00Z"))
                .await
        );
        let placement = Placement {
            target: Some(ThreadId::from_stored("ticket:OPS-7".to_owned())),
            added_at: Some(ts("2026-12-14T12:30:00Z")),
        };

        // The same ticket twice fails inside the transaction, after the
        // placement is written
        let twice = [ticket("OPS-7"), ticket("WEB-3"), ticket("WEB-3")];
        assert_err!(
            db.store
                .add_ticket_placement("ticket:WEB-3", &placement, &twice)
                .await
        );
        let saved = db.store.saved().await;
        assert_eq!(saved.placements, HashMap::new());
        assert_eq!(saved.contexts, cached.to_vec());

        let added = [ticket("OPS-7"), ticket("WEB-3")];
        assert_ok!(
            db.store
                .add_ticket_placement("ticket:WEB-3", &placement, &added)
                .await
        );
        let saved = db.store.saved().await;
        assert_eq!(
            saved.placements,
            HashMap::from([("ticket:WEB-3".to_owned(), placement)])
        );
        assert_eq!(saved.contexts, added.to_vec());
    }
}
