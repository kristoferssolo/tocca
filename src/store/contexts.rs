use crate::{
    domain::{Context, Source},
    store::{Result, Store, StoreError},
};
use sqlx::{Sqlite, SqliteConnection, Transaction};

pub(super) struct SerializedContext {
    key: String,
    payload: String,
}

impl Store {
    pub(super) async fn load_context_payloads_with(
        conn: &mut SqliteConnection,
    ) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar!(
            r#"
            SELECT
                payload
            FROM
                cached_contexts
            "#
        )
        .fetch_all(conn)
        .await?)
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
            key: context.key(),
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
        store::{open_temp_store, ts},
    };
    use claims::{assert_err, assert_ok, assert_some};
    use rstest::rstest;

    fn contexts_for(contexts: &[Context], source: Source) -> Vec<Context> {
        contexts
            .iter()
            .filter(|context| {
                matches!(
                    (source, context),
                    (Source::Jira, Context::Ticket(_))
                        | (Source::GitHub, Context::PullRequest(_))
                        | (Source::Slack, Context::Slack(_))
                )
            })
            .cloned()
            .collect()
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

    #[tokio::test]
    async fn round_trips_contexts_across_sources_and_reopens_cleanly() {
        let db = open_temp_store().await;
        let synced_at = ts("2026-04-08T10:00:00Z");
        let jira = vec![ticket("OPS-1", "Rotate queue keys")];
        let github = vec![pull_request("acme/worker", 42, "Fix retry jitter")];
        let slack = vec![slack_thread(
            "C01OPS",
            "1712570000.000100",
            "Can we deploy today?",
        )];

        assert_ok!(
            db.store
                .save_sync_snapshot(Source::Jira, &jira, synced_at)
                .await
        );
        assert_ok!(
            db.store
                .save_sync_snapshot(Source::GitHub, &github, synced_at)
                .await
        );
        assert_ok!(
            db.store
                .save_sync_snapshot(Source::Slack, &slack, synced_at)
                .await
        );

        let all = db.store.saved().await.contexts;
        assert_eq!(all.len(), 3);
        assert!(all.contains(&jira[0]));
        assert!(all.contains(&github[0]));
        assert!(all.contains(&slack[0]));

        assert_eq!(contexts_for(&all, Source::Jira), jira);
        assert_eq!(contexts_for(&all, Source::GitHub), github);
        assert_eq!(contexts_for(&all, Source::Slack), slack);

        db.store.close().await;
        let reopened = assert_ok!(Store::open(&db.path).await);
        assert_eq!(reopened.saved().await.contexts.len(), 3);
        reopened.close().await;
    }

    #[tokio::test]
    async fn replacing_one_source_preserves_other_sources_and_supports_empty_clear() {
        let db = open_temp_store().await;
        let synced_at = ts("2026-04-08T10:00:00Z");
        let jira_v1 = vec![
            ticket("OPS-1", "First version"),
            ticket("OPS-2", "Second ticket"),
        ];
        let github = vec![pull_request("acme/api", 9, "Add rate limiter")];

        assert_ok!(
            db.store
                .save_sync_snapshot(Source::Jira, &jira_v1, synced_at)
                .await
        );
        assert_ok!(
            db.store
                .save_sync_snapshot(Source::GitHub, &github, synced_at)
                .await
        );

        let jira_v2 = vec![ticket("OPS-3", "Fresh snapshot")];
        assert_ok!(
            db.store
                .save_sync_snapshot(Source::Jira, &jira_v2, synced_at)
                .await
        );

        let saved = db.store.saved().await.contexts;
        assert_eq!(contexts_for(&saved, Source::Jira), jira_v2);
        assert_eq!(contexts_for(&saved, Source::GitHub), github);

        assert_ok!(
            db.store
                .save_sync_snapshot(Source::Jira, &[], synced_at)
                .await
        );
        let saved = db.store.saved().await.contexts;
        assert_eq!(contexts_for(&saved, Source::Jira), Vec::new());
        assert_eq!(contexts_for(&saved, Source::GitHub), github);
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
        #[case] target_source: Source,
        #[case] bad_context: Context,
    ) {
        let db = open_temp_store().await;
        let synced_at = ts("2026-04-08T10:00:00Z");
        let original = match target_source {
            Source::Jira => vec![ticket("OPS-10", "Keep me")],
            Source::GitHub => vec![pull_request("acme/api", 10, "Keep me")],
            Source::Slack => vec![slack_thread("C10", "1712570000.000010", "Keep me")],
        };

        assert_ok!(
            db.store
                .save_sync_snapshot(target_source, &original, synced_at)
                .await
        );
        let error = assert_err!(
            db.store
                .save_sync_snapshot(target_source, &[bad_context], synced_at)
                .await
        );
        assert!(matches!(error, StoreError::ContextSourceMismatch { .. }));
        assert_eq!(db.store.saved().await.contexts, original);
    }

    #[tokio::test]
    async fn concurrent_source_replacements_on_wal_database_succeed() {
        let db = open_temp_store().await;
        let synced_at = ts("2026-04-08T10:00:00Z");
        let jira_store = db.store.clone();
        let github_store = db.store.clone();
        let slack_store = db.store.clone();

        let jira_task = tokio::spawn(async move {
            for round in 0_u32..8 {
                let batch = vec![ticket(&format!("OPS-{round}"), "Jira update")];
                jira_store
                    .save_sync_snapshot(Source::Jira, &batch, synced_at)
                    .await?;
            }
            Ok::<_, StoreError>(())
        });
        let github_task = tokio::spawn(async move {
            for round in 0_u64..8 {
                let batch = vec![pull_request("acme/api", round, "PR update")];
                github_store
                    .save_sync_snapshot(Source::GitHub, &batch, synced_at)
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
                slack_store
                    .save_sync_snapshot(Source::Slack, &batch, synced_at)
                    .await?;
            }
            Ok::<_, StoreError>(())
        });

        assert_ok!(assert_ok!(jira_task.await));
        assert_ok!(assert_ok!(github_task.await));
        assert_ok!(assert_ok!(slack_task.await));
        assert_eq!(db.store.saved().await.contexts.len(), 3);
    }
}
