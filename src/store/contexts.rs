use crate::{
    domain::Context,
    store::{Result, Source, Store, StoreError},
};
use sqlx::{Sqlite, SqliteExecutor, Transaction};
use std::fmt::Write as _;

pub(super) struct SerializedContext {
    key: String,
    payload: String,
}

fn context_key(context: &Context) -> String {
    match context {
        Context::Ticket(ticket) => ticket.key.as_str().to_owned(),
        Context::PullRequest(pr) => {
            let mut key = String::with_capacity(pr.repo.len().saturating_add(10));
            let _ = write!(key, "{}#{}", pr.repo, pr.number);
            key
        }
        Context::Slack(thread) => {
            let mut key = String::with_capacity(
                thread
                    .channel_id
                    .len()
                    .saturating_add(1)
                    .saturating_add(thread.thread_ts.len()),
            );
            let _ = write!(key, "{}/{}", thread.channel_id, thread.thread_ts);
            key
        }
        Context::Note(note) => note.id.0.clone(),
    }
}

impl Store {
    /// Atomically replace the cached context snapshot for `source`
    ///
    /// Validation and JSON serialization happen before opening the write
    /// transaction so the `SQLite` write lock is held only for the single
    /// delete and batch insert. If anything fails, the transaction rolls back
    /// and the previous snapshot remains intact.
    ///
    /// # Errors
    ///
    /// Returns an error if any context does not belong to `source`, if JSON
    /// serialization fails, or if the database transaction fails (including
    /// duplicate context keys within the same snapshot).
    pub async fn replace_contexts(&self, source: Source, contexts: &[Context]) -> Result<()> {
        let rows = serialize_snapshot(source, contexts)?;
        let source_name = source.as_str();

        // Acquire the WAL write lock up front so concurrent syncs wait on
        // busy_timeout instead of failing with SQLITE_BUSY_SNAPSHOT mid-write.
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        replace_contexts_in_tx(&mut tx, source_name, &rows).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Load all cached contexts across every source in a single query
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails or a stored JSON payload cannot be
    /// deserialized.
    pub async fn load_contexts(&self) -> Result<Vec<Context>> {
        let payloads = Self::load_context_payloads_with(&self.pool).await?;
        decode_payloads(&payloads)
    }

    pub(super) async fn load_context_payloads_with<'e, E>(executor: E) -> Result<Vec<String>>
    where
        E: SqliteExecutor<'e>,
    {
        Ok(sqlx::query_scalar!(
            r#"
            SELECT
                payload
            FROM
                cached_contexts
            "#
        )
        .fetch_all(executor)
        .await?)
    }

    /// Load all cached contexts for a single `source`
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails or a stored JSON payload cannot be
    /// deserialized.
    pub async fn load_contexts_for_source(&self, source: Source) -> Result<Vec<Context>> {
        let source_name = source.as_str();
        let payloads = sqlx::query_scalar!(
            r#"
            SELECT
                payload
            FROM
                cached_contexts
            WHERE
                source = ?1
            "#,
            source_name,
        )
        .fetch_all(&self.pool)
        .await?;

        decode_payloads(&payloads)
    }
}

pub(super) async fn replace_contexts_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    source_name: &str,
    rows: &[SerializedContext],
) -> Result<()> {
    sqlx::query!(
        r#"
        DELETE FROM
            cached_contexts
        WHERE
            source = ?1
        "#,
        source_name,
    )
    .execute(&mut **tx)
    .await?;

    let (chunks, remainder) = rows.as_chunks::<16>();
    for chunk in chunks {
        insert_context_chunk(tx, source_name, chunk).await?;
    }

    for row in remainder {
        sqlx::query!(
            r#"
            INSERT INTO
                cached_contexts (source, context_key, payload)
            VALUES
                (?1, ?2, ?3)
            "#,
            source_name,
            row.key,
            row.payload,
        )
        .execute(&mut **tx)
        .await?;
    }

    Ok(())
}

async fn insert_context_chunk(
    tx: &mut Transaction<'_, Sqlite>,
    source_name: &str,
    [
        r0,
        r1,
        r2,
        r3,
        r4,
        r5,
        r6,
        r7,
        r8,
        r9,
        r10,
        r11,
        r12,
        r13,
        r14,
        r15,
    ]: &[SerializedContext; 16],
) -> Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO
            cached_contexts (source, context_key, payload)
        VALUES
            (?1, ?2, ?3),
            (?1, ?4, ?5),
            (?1, ?6, ?7),
            (?1, ?8, ?9),
            (?1, ?10, ?11),
            (?1, ?12, ?13),
            (?1, ?14, ?15),
            (?1, ?16, ?17),
            (?1, ?18, ?19),
            (?1, ?20, ?21),
            (?1, ?22, ?23),
            (?1, ?24, ?25),
            (?1, ?26, ?27),
            (?1, ?28, ?29),
            (?1, ?30, ?31),
            (?1, ?32, ?33)
        "#,
        source_name,
        r0.key,
        r0.payload,
        r1.key,
        r1.payload,
        r2.key,
        r2.payload,
        r3.key,
        r3.payload,
        r4.key,
        r4.payload,
        r5.key,
        r5.payload,
        r6.key,
        r6.payload,
        r7.key,
        r7.payload,
        r8.key,
        r8.payload,
        r9.key,
        r9.payload,
        r10.key,
        r10.payload,
        r11.key,
        r11.payload,
        r12.key,
        r12.payload,
        r13.key,
        r13.payload,
        r14.key,
        r14.payload,
        r15.key,
        r15.payload,
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(super) fn serialize_snapshot(
    source: Source,
    contexts: &[Context],
) -> Result<Vec<SerializedContext>> {
    let mut rows = Vec::with_capacity(contexts.len());
    for context in contexts {
        validate_context_source(source, context)?;
        rows.push(SerializedContext {
            key: context_key(context),
            payload: serde_json::to_string(context)?,
        });
    }
    Ok(rows)
}

fn validate_context_source(expected: Source, context: &Context) -> Result<()> {
    let actual_source = match context {
        Context::Ticket(_) => Source::Jira,
        Context::PullRequest(_) => Source::GitHub,
        Context::Slack(_) => Source::Slack,
        Context::Note(_) => {
            return Err(StoreError::ContextSourceMismatch {
                expected,
                actual: "note",
            });
        }
    };

    if actual_source != expected {
        return Err(StoreError::ContextSourceMismatch {
            expected,
            actual: actual_source.as_str(),
        });
    }

    Ok(())
}

pub(super) fn decode_payloads(payloads: &[String]) -> Result<Vec<Context>> {
    let mut contexts = Vec::with_capacity(payloads.len());
    for payload in payloads {
        contexts.push(serde_json::from_str(payload)?);
    }
    Ok(contexts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{ChannelKind, Note, NoteId, StatusCategory, TicketKey},
        fixtures::builders,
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

    fn ticket(key: &str, summary: &str) -> Context {
        builders::ticket(
            &assert_some!(TicketKey::parse(key)),
            summary,
            ("In Progress", StatusCategory::InProgress),
            ts("2026-04-08T10:00:00Z"),
        )
    }

    fn pull_request(repo: &str, number: u64, title: &str) -> Context {
        let alex = builders::person("dev-1", "Alex");
        let mut comment = builders::message(
            &alex,
            "Could you double-check the retry backoff?",
            ts("2026-04-08T10:05:00Z"),
        );
        comment.url = Some(format!(
            "https://github.example.test/{repo}/pull/{number}#discussion_1"
        ));
        let mut pr = builders::pull_request(("", number), title, alex, ts("2026-04-08T10:05:00Z"));
        pr.repo = repo.to_owned();
        pr.url = format!("https://github.example.test/{repo}/pull/{number}");
        pr.unanswered = vec![comment];
        pr.ticket = TicketKey::parse("OPS-100");
        Context::PullRequest(pr)
    }

    fn slack_thread(channel_id: &str, thread_ts: &str, text: &str) -> Context {
        let sam = builders::person("U123", "Sam");
        let mut slack = builders::slack(
            "backend-ops",
            ChannelKind::Channel,
            vec![builders::message(&sam, text, ts("2026-04-08T10:10:00Z"))],
            None,
        );
        slack.channel_id = channel_id.to_owned();
        slack.thread_ts = thread_ts.to_owned();
        slack.permalink = format!("https://slack.example.test/archives/{channel_id}/p{thread_ts}");
        Context::Slack(slack)
    }

    #[test]
    fn decodes_pull_requests_cached_before_staging_tracking() {
        let Context::PullRequest(mut current) = pull_request("acme/api", 7, "Cache") else {
            panic!("expected a pull request");
        };
        current.merged_at = Some(ts("2026-04-08T10:05:00Z"));
        current.staging = crate::domain::Staging::Deployed;
        let mut payload = assert_ok!(serde_json::to_value(Context::PullRequest(current.clone())));
        let fields = assert_some!(payload["PullRequest"].as_object_mut());
        assert_some!(fields.remove("merged_at"));
        assert_some!(fields.remove("staging"));

        let decoded = assert_ok!(decode_payloads(&[payload.to_string()]));
        current.merged_at = None;
        current.staging = crate::domain::Staging::Untracked;
        assert_eq!(decoded, [Context::PullRequest(current)]);
    }

    #[test]
    fn decodes_pull_requests_cached_before_branch_names() {
        let Context::PullRequest(mut current) = pull_request("acme/api", 7, "Cache") else {
            panic!("expected a pull request");
        };
        current.head_branch = "feature/cache".to_owned();
        current.base_branch = "main".to_owned();
        let mut payload = assert_ok!(serde_json::to_value(Context::PullRequest(current.clone())));
        let fields = assert_some!(payload["PullRequest"].as_object_mut());
        assert_some!(fields.remove("head_branch"));
        assert_some!(fields.remove("base_branch"));

        let decoded = assert_ok!(decode_payloads(&[payload.to_string()]));
        current.head_branch.clear();
        current.base_branch.clear();
        assert_eq!(decoded, [Context::PullRequest(current)]);
    }

    #[rstest]
    #[tokio::test]
    async fn round_trips_contexts_across_sources_and_reopens_cleanly(#[future] db: TempStore) {
        let db = db.await;
        let jira = vec![ticket("OPS-1", "Rotate queue keys")];
        let github = vec![pull_request("acme/worker", 42, "Fix retry jitter")];
        let slack = vec![slack_thread(
            "C01OPS",
            "1712570000.000100",
            "Can we deploy today?",
        )];

        assert_ok!(db.store.replace_contexts(Source::Jira, &jira).await);
        assert_ok!(db.store.replace_contexts(Source::GitHub, &github).await);
        assert_ok!(db.store.replace_contexts(Source::Slack, &slack).await);

        let all = assert_ok!(db.store.load_contexts().await);
        assert_eq!(all.len(), 3);
        assert!(all.contains(&jira[0]));
        assert!(all.contains(&github[0]));
        assert!(all.contains(&slack[0]));

        assert_ok_eq!(db.store.load_contexts_for_source(Source::Jira).await, jira);
        assert_ok_eq!(
            db.store.load_contexts_for_source(Source::GitHub).await,
            github
        );
        assert_ok_eq!(
            db.store.load_contexts_for_source(Source::Slack).await,
            slack
        );

        db.store.close().await;
        let reopened = assert_ok!(Store::open(&db.path).await);
        assert_eq!(assert_ok!(reopened.load_contexts().await).len(), 3);
        reopened.close().await;
    }

    #[rstest]
    #[tokio::test]
    async fn replacing_one_source_preserves_other_sources_and_supports_empty_clear(
        #[future] db: TempStore,
    ) {
        let db = db.await;
        let jira_v1 = vec![
            ticket("OPS-1", "First version"),
            ticket("OPS-2", "Second ticket"),
        ];
        let github = vec![pull_request("acme/api", 9, "Add rate limiter")];

        assert_ok!(db.store.replace_contexts(Source::Jira, &jira_v1).await);
        assert_ok!(db.store.replace_contexts(Source::GitHub, &github).await);

        let jira_v2 = vec![ticket("OPS-3", "Fresh snapshot")];
        assert_ok!(db.store.replace_contexts(Source::Jira, &jira_v2).await);

        assert_ok_eq!(
            db.store.load_contexts_for_source(Source::Jira).await,
            jira_v2
        );
        assert_ok_eq!(
            db.store.load_contexts_for_source(Source::GitHub).await,
            github
        );

        assert_ok!(db.store.replace_contexts(Source::Jira, &[]).await);
        assert_ok_eq!(
            db.store.load_contexts_for_source(Source::Jira).await,
            Vec::new()
        );
        assert_ok_eq!(
            db.store.load_contexts_for_source(Source::GitHub).await,
            github
        );
    }

    #[rstest]
    #[case::ticket_under_github(Source::GitHub, ticket("OPS-1", "Wrong source"))]
    #[case::pr_under_slack(Source::Slack, pull_request("acme/api", 1, "Wrong source"))]
    #[case::slack_under_jira(Source::Jira, slack_thread("C1", "1.0", "Wrong source"))]
    #[case::note_under_jira(
        Source::Jira,
        Context::Note(Note {
            id: NoteId("n1".to_owned()),
            thread: None,
            text: "Local note".to_owned(),
            created_at: ts("2026-04-08T10:00:00Z"),
        })
    )]
    #[tokio::test]
    async fn rejects_mismatched_context_source_without_touching_existing_snapshot(
        #[future] db: TempStore,
        #[case] target_source: Source,
        #[case] bad_context: Context,
    ) {
        let db = db.await;
        let original = match target_source {
            Source::Jira => vec![ticket("OPS-10", "Keep me")],
            Source::GitHub => vec![pull_request("acme/api", 10, "Keep me")],
            Source::Slack => vec![slack_thread("C10", "1712570000.000010", "Keep me")],
        };

        assert_ok!(db.store.replace_contexts(target_source, &original).await);
        let error = assert_err!(
            db.store
                .replace_contexts(target_source, &[bad_context])
                .await
        );
        assert!(matches!(error, StoreError::ContextSourceMismatch { .. }));
        assert_ok_eq!(
            db.store.load_contexts_for_source(target_source).await,
            original
        );
    }

    #[rstest]
    #[tokio::test]
    async fn failed_replace_on_duplicate_key_rolls_back_and_keeps_old_snapshot(
        #[future] db: TempStore,
    ) {
        let db = db.await;
        let original = vec![
            ticket("OPS-10", "Original first"),
            ticket("OPS-11", "Original second"),
        ];
        assert_ok!(db.store.replace_contexts(Source::Jira, &original).await);

        let duplicate_batch = vec![
            ticket("OPS-20", "New row"),
            ticket("OPS-20", "Duplicate key forces constraint failure"),
        ];
        assert_err!(
            db.store
                .replace_contexts(Source::Jira, &duplicate_batch)
                .await
        );

        assert_ok_eq!(
            db.store.load_contexts_for_source(Source::Jira).await,
            original
        );
    }

    #[rstest]
    #[tokio::test]
    async fn failed_replace_from_database_abort_rolls_back_and_keeps_old_snapshot(
        #[future] db: TempStore,
    ) {
        let db = db.await;
        let original = vec![ticket("OPS-30", "Must survive failed replace")];
        assert_ok!(db.store.replace_contexts(Source::Jira, &original).await);

        assert_ok!(
            sqlx::query!(
                r#"
                CREATE TRIGGER abort_broken_context
                BEFORE INSERT ON cached_contexts
                WHEN NEW.context_key = 'OPS-999'
                BEGIN
                    SELECT RAISE(ABORT, 'simulated mid-transaction failure');
                END
                "#
            )
            .execute(&db.store.pool)
            .await
        );

        let failing_batch = vec![
            ticket("OPS-31", "First row inserts before abort"),
            ticket("OPS-999", "Triggers abort mid-batch"),
        ];
        assert_err!(
            db.store
                .replace_contexts(Source::Jira, &failing_batch)
                .await
        );

        assert_eq!(
            assert_ok!(db.store.load_contexts_for_source(Source::Jira).await),
            original
        );
    }

    #[rstest]
    #[tokio::test]
    async fn concurrent_source_replacements_on_wal_database_succeed(#[future] db: TempStore) {
        let db = db.await;
        let jira_store = db.store.clone();
        let github_store = db.store.clone();
        let slack_store = db.store.clone();

        let jira_task = tokio::spawn(async move {
            for round in 0_u32..8 {
                let batch = vec![ticket(&format!("OPS-{round}"), "Jira update")];
                jira_store.replace_contexts(Source::Jira, &batch).await?;
            }
            Ok::<_, StoreError>(())
        });
        let github_task = tokio::spawn(async move {
            for round in 0_u64..8 {
                let batch = vec![pull_request("acme/api", round, "PR update")];
                github_store
                    .replace_contexts(Source::GitHub, &batch)
                    .await?;
            }
            Ok::<_, StoreError>(())
        });
        let slack_task = tokio::spawn(async move {
            for round in 0_u32..8 {
                let batch = vec![slack_thread(
                    "C01",
                    &format!("171257000{round}.000001"),
                    "Ping",
                )];
                slack_store.replace_contexts(Source::Slack, &batch).await?;
            }
            Ok::<_, StoreError>(())
        });

        assert_ok!(assert_ok!(jira_task.await));
        assert_ok!(assert_ok!(github_task.await));
        assert_ok!(assert_ok!(slack_task.await));
        assert_eq!(assert_ok!(db.store.load_contexts().await).len(), 3);
    }
}
