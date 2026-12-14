use crate::{
    domain::{Note, NoteId, ThreadId},
    store::{
        Result, Store, StoreError,
        time::{format_timestamp, parse_timestamp},
    },
};
use jiff::Timestamp;
use sqlx::SqliteExecutor;

#[derive(Debug)]
struct NoteRow {
    id: String,
    thread_id: Option<String>,
    text: String,
    created_at: String,
}

impl TryFrom<NoteRow> for Note {
    type Error = StoreError;

    fn try_from(row: NoteRow) -> Result<Self> {
        Ok(Self {
            id: NoteId(row.id),
            thread: row.thread_id.map(ThreadId::from_stored),
            text: row.text,
            created_at: parse_timestamp("notes.created_at", &row.created_at)?,
        })
    }
}

impl Store {
    /// Create a new note, optionally attached to `thread`, with a generated [`NoteId`]
    ///
    /// # Errors
    ///
    /// Returns an error if the database insert fails.
    pub async fn create_note(
        &self,
        thread: Option<&ThreadId>,
        text: &str,
        created_at: Timestamp,
    ) -> Result<Note> {
        let thread_id = thread.map(ThreadId::as_str);
        let stored_at = format_timestamp(created_at);

        let id = sqlx::query_scalar!(
            r#"
            INSERT INTO
                notes (id, thread_id, text, created_at)
            VALUES
                (lower(hex(randomblob(16))), ?1, ?2, ?3)
            RETURNING
                id
            "#,
            thread_id,
            text,
            stored_at,
        )
        .fetch_one(&self.pool)
        .await?;

        Ok(Note {
            id: NoteId(id),
            thread: thread.cloned(),
            text: text.to_owned(),
            created_at,
        })
    }

    /// Replace the body text of an existing note, returning `None` if no note has `id`
    ///
    /// # Errors
    ///
    /// Returns an error if the database update fails or the stored row is malformed.
    pub async fn edit_note(&self, id: &NoteId, text: &str) -> Result<Option<Note>> {
        let note_id = id.0.as_str();
        let row = sqlx::query_as!(
            NoteRow,
            r#"
            UPDATE
                notes
            SET
                text = ?2
            WHERE
                id = ?1
            RETURNING
                id,
                thread_id,
                text,
                created_at
            "#,
            note_id,
            text,
        )
        .fetch_optional(&self.pool)
        .await?;

        row.map(Note::try_from).transpose()
    }

    /// Delete a note by [`NoteId`], returning whether a row was removed
    ///
    /// # Errors
    ///
    /// Returns an error if the database delete fails.
    pub async fn delete_note(&self, id: &NoteId) -> Result<bool> {
        let note_id = id.0.as_str();
        let outcome = sqlx::query!(
            r#"
            DELETE FROM
                notes
            WHERE
                id = ?1
            "#,
            note_id,
        )
        .execute(&self.pool)
        .await?;

        Ok(outcome.rows_affected() > 0)
    }

    /// List every note attached to `thread_id`, oldest first
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails or any stored note row is malformed.
    pub async fn list_notes_for_thread(&self, thread_id: &ThreadId) -> Result<Vec<Note>> {
        let thread_id = thread_id.as_str();
        let rows = sqlx::query_as!(
            NoteRow,
            r#"
            SELECT
                id,
                thread_id,
                text,
                created_at
            FROM
                notes
            WHERE
                thread_id = ?1
            ORDER BY
                created_at ASC,
                id ASC
            "#,
            thread_id,
        )
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter().map(Note::try_from).collect()
    }

    /// List all notes across all threads (including standalone notes), oldest first
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails or any stored note row is malformed.
    pub async fn list_notes(&self) -> Result<Vec<Note>> {
        Self::list_notes_with(&self.pool).await
    }

    pub(super) async fn list_notes_with<'e, E>(executor: E) -> Result<Vec<Note>>
    where
        E: SqliteExecutor<'e>,
    {
        let rows = sqlx::query_as!(
            NoteRow,
            r#"
            SELECT
                id,
                thread_id,
                text,
                created_at
            FROM
                notes
            ORDER BY
                created_at ASC,
                id ASC
            "#
        )
        .fetch_all(executor)
        .await?;

        rows.into_iter().map(Note::try_from).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::TicketKey,
        store::{TempStore, open_temp_store},
    };
    use claims::{assert_none, assert_ok, assert_ok_eq, assert_some, assert_some_eq};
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
    #[tokio::test]
    async fn creates_lists_by_thread_and_lists_all_in_chronological_order(#[future] db: TempStore) {
        let db = db.await;
        let thread_a = ticket_thread("OPS-10");
        let thread_b = ThreadId::for_slack_thread("C01TEAM", "1712500000.000100");

        let standalone = assert_ok!(
            db.store
                .create_note(
                    None,
                    "Follow up on release checklist",
                    ts("2026-04-08T09:00:00.5Z")
                )
                .await
        );
        let first_a = assert_ok!(
            db.store
                .create_note(
                    Some(&thread_a),
                    "Initial triage",
                    ts("2026-04-08T09:00:00Z")
                )
                .await
        );
        let second_a = assert_ok!(
            db.store
                .create_note(
                    Some(&thread_a),
                    "Waiting on staging logs",
                    ts("2026-04-08T10:15:00Z")
                )
                .await
        );
        let only_b = assert_ok!(
            db.store
                .create_note(
                    Some(&thread_b),
                    "Ask Maya in standup",
                    ts("2026-04-08T09:30:00Z")
                )
                .await
        );

        assert_ne!(first_a.id, second_a.id);
        assert_ok_eq!(
            db.store.list_notes_for_thread(&thread_a).await,
            vec![first_a.clone(), second_a.clone()]
        );
        assert_ok_eq!(
            db.store.list_notes_for_thread(&thread_b).await,
            vec![only_b.clone()]
        );
        assert_ok_eq!(
            db.store.list_notes().await,
            vec![first_a, standalone, only_b, second_a]
        );
    }

    #[rstest]
    #[tokio::test]
    async fn edits_and_deletes_notes(#[future] db: TempStore) {
        let db = db.await;
        let thread = ticket_thread("OPS-42");

        let created = assert_ok!(
            db.store
                .create_note(Some(&thread), "Draft note", ts("2026-04-08T11:00:00Z"))
                .await
        );

        let updated = assert_some_eq!(
            assert_ok!(db.store.edit_note(&created.id, "Updated note").await),
            Note {
                text: "Updated note".to_owned(),
                ..created.clone()
            }
        );

        assert_ok_eq!(db.store.list_notes_for_thread(&thread).await, vec![updated]);

        let missing_id = NoteId("00000000000000000000000000000000".to_owned());
        assert_none!(assert_ok!(db.store.edit_note(&missing_id, "Ignored").await));
        assert_ok_eq!(db.store.delete_note(&missing_id).await, false);

        assert_ok_eq!(db.store.delete_note(&created.id).await, true);
        assert_ok_eq!(db.store.delete_note(&created.id).await, false);
        assert_ok_eq!(db.store.list_notes().await, Vec::new());
    }
}
