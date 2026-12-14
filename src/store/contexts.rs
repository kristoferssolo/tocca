use crate::{
    domain::Context,
    store::{Result, Source, Store, StoreError},
};
use serde::{Serialize, Serializer};
use sqlx::{Sqlite, SqliteExecutor, Transaction};
use std::io;

#[derive(Serialize)]
struct SnapshotEntry<'a> {
    key: ContextKey<'a>,
    context: &'a Context,
}

struct ContextKey<'a>(&'a Context);

impl Serialize for ContextKey<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        match self.0 {
            Context::Ticket(ticket) => serializer.serialize_str(ticket.key.as_str()),
            Context::PullRequest(pr) => {
                serializer.collect_str(&format_args!("{}#{}", pr.repo, pr.number))
            }
            Context::Slack(thread) => {
                serializer.collect_str(&format_args!("{}/{}", thread.channel_id, thread.thread_ts))
            }
            Context::Note(note) => serializer.serialize_str(&note.id.0),
        }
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
        let batch_json = serialize_snapshot(source, contexts)?;
        let source_name = source.as_str();

        // Acquire the WAL write lock up front so concurrent syncs wait on
        // busy_timeout instead of failing with SQLITE_BUSY_SNAPSHOT mid-write.
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        replace_contexts_in_tx(&mut tx, source_name, batch_json.as_deref()).await?;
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
        Self::load_contexts_with(&self.pool).await
    }

    pub(super) async fn load_contexts_with<'e, E>(executor: E) -> Result<Vec<Context>>
    where
        E: SqliteExecutor<'e>,
    {
        let payloads = sqlx::query_scalar!(
            r#"
            SELECT
                payload
            FROM
                cached_contexts
            "#
        )
        .fetch_all(executor)
        .await?;

        decode_payloads(&payloads)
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
    batch_json: Option<&str>,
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

    if let Some(batch_json) = batch_json {
        sqlx::query!(
            r#"
            INSERT INTO
                cached_contexts (source, context_key, payload)
            SELECT
                ?1,
                json_extract(value, '$.key'),
                json_extract(value, '$.context')
            FROM
                json_each(?2)
            "#,
            source_name,
            batch_json,
        )
        .execute(&mut **tx)
        .await?;
    }

    Ok(())
}

pub(super) fn serialize_snapshot(source: Source, contexts: &[Context]) -> Result<Option<String>> {
    if contexts.is_empty() {
        return Ok(None);
    }

    let mut entries = Vec::with_capacity(contexts.len());
    for context in contexts {
        validate_context_source(source, context)?;
        entries.push(SnapshotEntry {
            key: ContextKey(context),
            context,
        });
    }

    let mut buf = Vec::with_capacity(contexts.len().saturating_mul(256));
    serde_json::to_writer(&mut buf, &entries)?;
    let json = String::from_utf8(buf)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok(Some(json))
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

fn decode_payloads(payloads: &[String]) -> Result<Vec<Context>> {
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
        domain::{
            ChannelKind, Checks, Discussion, Message, Note, NoteId, Person, PrRole, PrState,
            PullRequest, Relations, ReviewDecision, SlackThread, Staging, StatusCategory, Ticket,
            TicketKey,
        },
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
        Context::Ticket(Ticket {
            key: assert_some!(TicketKey::parse(key)),
            summary: summary.to_owned(),
            status: "In Progress".to_owned(),
            category: StatusCategory::InProgress,
            url: format!("https://jira.example.test/browse/{key}"),
            updated_at: ts("2026-04-08T10:00:00Z"),
            discussion: Discussion::default(),
            relations: Relations::default(),
            not_mine: false,
            unavailable: None,
        })
    }

    fn pull_request(repo: &str, number: u64, title: &str) -> Context {
        Context::PullRequest(PullRequest {
            repo: repo.to_owned(),
            number,
            title: title.to_owned(),
            url: format!("https://github.example.test/{repo}/pull/{number}"),
            description: String::new(),
            author: Person {
                id: "dev-1".to_owned(),
                name: "Alex".to_owned(),
            },
            role: PrRole::Reviewer { requested: true },
            state: PrState::Open,
            checks: Checks::Passing,
            review: ReviewDecision::Pending,
            unanswered: vec![Message {
                author: Person {
                    id: "dev-1".to_owned(),
                    name: "Alex".to_owned(),
                },
                from_me: false,
                text: "Could you double-check the retry backoff?".to_owned(),
                at: ts("2026-04-08T10:05:00Z"),
                url: Some(format!(
                    "https://github.example.test/{repo}/pull/{number}#discussion_1"
                )),
                mentions_me: false,
            }],
            reviewed_at: None,
            ticket: TicketKey::parse("OPS-100"),
            updated_at: ts("2026-04-08T10:05:00Z"),
            merged_at: None,
            head_branch: String::new(),
            base_branch: String::new(),
            staging: Staging::Untracked,
        })
    }

    fn slack_thread(channel_id: &str, thread_ts: &str, text: &str) -> Context {
        Context::Slack(SlackThread {
            skipped: 0,
            channel_id: channel_id.to_owned(),
            channel_name: "backend-ops".to_owned(),
            kind: ChannelKind::Channel,
            thread_ts: thread_ts.to_owned(),
            permalink: format!("https://slack.example.test/archives/{channel_id}/p{thread_ts}"),
            messages: vec![Message {
                author: Person {
                    id: "U123".to_owned(),
                    name: "Sam".to_owned(),
                },
                from_me: false,
                text: text.to_owned(),
                at: ts("2026-04-08T10:10:00Z"),
                url: None,
                mentions_me: false,
            }],
            ticket: None,
        })
    }

    #[test]
    fn decodes_pull_requests_cached_before_staging_tracking() {
        let current = pull_request("acme/api", 7, "Cache");
        let mut payload = assert_ok!(serde_json::to_value(&current));
        let fields = assert_some!(payload["PullRequest"].as_object_mut());
        assert_some!(fields.remove("merged_at"));
        assert_some!(fields.remove("staging"));

        let decoded = assert_ok!(decode_payloads(&[payload.to_string()]));
        assert_eq!(decoded, [current]);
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
