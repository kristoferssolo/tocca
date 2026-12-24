use crate::{
    domain::{ReadMark, ReadState},
    store::{
        Result, Store,
        time::{format_timestamp, parse_timestamp},
    },
};
use jiff::Timestamp;
use sqlx::SqliteConnection;
use std::collections::HashMap;

impl Store {
    /// Load what the user has read
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails or a stored time is malformed.
    pub async fn load_reads(&self) -> Result<ReadState> {
        let mut conn = self.pool.acquire().await?;
        Self::load_reads_with(&mut conn).await
    }

    pub(super) async fn load_reads_with(conn: &mut SqliteConnection) -> Result<ReadState> {
        let since = sqlx::query_scalar!(
            r#"
            SELECT
                since
            FROM
                read_baseline
            WHERE
                id = 1
            "#
        )
        .fetch_one(&mut *conn)
        .await?;
        let rows = sqlx::query!(
            r#"
            SELECT
                context_key,
                read_at,
                marked_unread AS "marked_unread: bool"
            FROM
                context_reads
            "#
        )
        .fetch_all(&mut *conn)
        .await?;
        let mut contexts = HashMap::with_capacity(rows.len());
        for row in rows {
            contexts.insert(
                row.context_key,
                ReadMark {
                    read_at: parse_timestamp("context_reads.read_at", &row.read_at)?,
                    unread: row.marked_unread,
                },
            );
        }
        Ok(ReadState {
            since: parse_timestamp("read_baseline.since", &since)?,
            contexts,
        })
    }

    /// Mark each context in `reads`, a context key and the time it is read
    /// through, read and no longer unread by hand. A context's read time
    /// never moves back.
    ///
    /// # Errors
    ///
    /// Returns an error if a database write or the transaction fails.
    pub async fn mark_read(&self, reads: &[(String, Timestamp)]) -> Result<()> {
        match reads {
            [] => Ok(()),
            [(context_key, through)] => {
                let read_at = format_timestamp(*through);
                sqlx::query!(
                    r#"
                    INSERT INTO
                        context_reads (context_key, read_at, marked_unread)
                    VALUES
                        (?1, ?2, 0) ON CONFLICT (context_key) DO
                    UPDATE
                    SET
                        read_at = MAX(read_at, excluded.read_at),
                        marked_unread = 0
                    "#,
                    context_key,
                    read_at,
                )
                .execute(&self.pool)
                .await?;
                Ok(())
            }
            _ => {
                let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
                for (context_key, through) in reads {
                    let read_at = format_timestamp(*through);
                    sqlx::query!(
                        r#"
                        INSERT INTO
                            context_reads (context_key, read_at, marked_unread)
                        VALUES
                            (?1, ?2, 0) ON CONFLICT (context_key) DO
                        UPDATE
                        SET
                            read_at = MAX(read_at, excluded.read_at),
                            marked_unread = 0
                        "#,
                        context_key,
                        read_at,
                    )
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await?;
                Ok(())
            }
        }
    }

    /// Mark the contexts with `context_keys` unread by hand. One the user
    /// never read keeps `since` as when it was last read.
    ///
    /// # Errors
    ///
    /// Returns an error if a database write or the transaction fails.
    pub async fn mark_unread(&self, context_keys: &[String], since: Timestamp) -> Result<()> {
        match context_keys {
            [] => Ok(()),
            [context_key] => {
                let since = format_timestamp(since);
                sqlx::query!(
                    r#"
                    INSERT INTO
                        context_reads (context_key, read_at, marked_unread)
                    VALUES
                        (?1, ?2, 1) ON CONFLICT (context_key) DO
                    UPDATE
                    SET
                        marked_unread = 1
                    "#,
                    context_key,
                    since,
                )
                .execute(&self.pool)
                .await?;
                Ok(())
            }
            _ => {
                let since = format_timestamp(since);
                let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
                for context_key in context_keys {
                    sqlx::query!(
                        r#"
                        INSERT INTO
                            context_reads (context_key, read_at, marked_unread)
                        VALUES
                            (?1, ?2, 1) ON CONFLICT (context_key) DO
                        UPDATE
                        SET
                            marked_unread = 1
                        "#,
                        context_key,
                        since,
                    )
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await?;
                Ok(())
            }
        }
    }

    /// Count activity before `since` as read, in place of the first launch
    #[cfg(test)]
    pub(crate) async fn set_read_since(&self, since: Timestamp) -> Result<()> {
        let since = format_timestamp(since);
        sqlx::query!(
            r#"
            UPDATE
                read_baseline
            SET
                since = ?1
            WHERE
                id = 1
            "#,
            since,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        domain::{ReadMark, ReadState},
        store::{TempStore, open_temp_store},
    };
    use claims::{assert_ok, assert_ok_eq};
    use jiff::{SignedDuration, Timestamp};
    use rstest::{fixture, rstest};
    use std::collections::HashMap;

    #[fixture]
    async fn db() -> TempStore {
        open_temp_store().await
    }

    fn ts(raw: &str) -> Timestamp {
        assert_ok!(raw.parse())
    }

    #[rstest]
    #[tokio::test]
    async fn a_new_store_counts_everything_before_it_as_read(#[future] db: TempStore) {
        let reads = assert_ok!(db.await.store.load_reads().await);
        let age = Timestamp::now().duration_since(reads.since);
        assert!(
            age >= SignedDuration::ZERO && age < SignedDuration::from_mins(1),
            "since is when the migration ran, {age} ago"
        );
        assert_eq!(reads.contexts, HashMap::new());
    }

    #[rstest]
    #[tokio::test]
    async fn reads_and_unreads_contexts(#[future] db: TempStore) {
        let db = db.await;
        assert_ok!(db.store.set_read_since(ts("2026-12-14T08:00:00Z")).await);
        let read = ts("2026-12-14T10:00:00.5Z");
        let reads = [
            ("slack:C1/1.0".to_owned(), read),
            ("ticket:OPS-7".to_owned(), read),
        ];
        assert_ok!(db.store.mark_read(&reads).await);
        let since = assert_ok!(db.store.load_reads().await).since;

        // Marking unread keeps when it was read, and a context never read
        // starts from `since`
        let never_read = "pr:acme/api#5".to_owned();
        assert_ok!(
            db.store
                .mark_unread(&["ticket:OPS-7".to_owned(), never_read.clone()], since)
                .await
        );
        assert_ok_eq!(
            db.store.load_reads().await,
            ReadState {
                since,
                contexts: HashMap::from([
                    (
                        "slack:C1/1.0".to_owned(),
                        ReadMark {
                            read_at: read,
                            unread: false
                        }
                    ),
                    (
                        "ticket:OPS-7".to_owned(),
                        ReadMark {
                            read_at: read,
                            unread: true
                        }
                    ),
                    (
                        never_read.clone(),
                        ReadMark {
                            read_at: since,
                            unread: true
                        }
                    ),
                ]),
            }
        );

        // Reading it again clears the mark, without moving the read time back
        assert_ok!(
            db.store
                .mark_read(&[("ticket:OPS-7".to_owned(), ts("2026-12-14T09:00:00Z"))])
                .await
        );
        let later = ts("2026-12-14T11:00:00Z");
        assert_ok!(db.store.mark_read(&[(never_read.clone(), later)]).await);
        let reads = assert_ok!(db.store.load_reads().await);
        assert_eq!(
            (
                reads.contexts.get("ticket:OPS-7").copied(),
                reads.contexts.get(&never_read).copied(),
            ),
            (
                Some(ReadMark {
                    read_at: read,
                    unread: false
                }),
                Some(ReadMark {
                    read_at: later,
                    unread: false
                }),
            )
        );
    }
}
