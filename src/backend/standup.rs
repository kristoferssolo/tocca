use crate::{
    api::StandupDraft,
    config::StandupConfig,
    domain::Thread,
    standup::{
        Cli, MeetingSchedule, Reported, RunError, ScheduleError, build_input, meeting_window,
        parse_reply, render_prompt,
    },
    store::StandupReport,
};
use jiff::Timestamp;
use std::{borrow::Borrow, time::Duration};
use thiserror::Error;

/// How long the CLI may take to answer
const CLI_TIMEOUT: Duration = Duration::from_secs(90);

/// Why a standup could not be drafted
#[derive(Debug, Error)]
pub enum StandupError {
    #[error(transparent)]
    Schedule(#[from] ScheduleError),
    #[error("could not build the standup prompt")]
    Prompt(#[from] serde_json::Error),
    #[error(transparent)]
    Run(#[from] RunError),
}

pub fn cli(config: &StandupConfig) -> Cli {
    Cli {
        provider: config.provider,
        executable: config.cli_path.clone(),
        model: config.model.clone(),
        timeout: CLI_TIMEOUT,
    }
}

/// Builds the prompt for the meeting around `now` and passes it to `run`.
/// Returns the draft with what it reports as done.
///
/// Work is left out when one of the `saved` standups for an earlier meeting
/// reported it. Those for the same meeting do not count, so drafting again
/// reports the same work.
///
/// A reply without the three expected items is returned as
/// [`StandupDraft::Unparsed`] so the user can still copy and edit it.
pub async fn draft<T, F, Fut>(
    threads: &[T],
    config: &StandupConfig,
    saved: Vec<StandupReport>,
    now: Timestamp,
    run: F,
) -> Result<(StandupDraft, Reported), StandupError>
where
    T: Borrow<Thread> + Sync,
    F: FnOnce(String) -> Fut + Send,
    Fut: Future<Output = Result<String, RunError>> + Send,
{
    let schedule = MeetingSchedule::new(
        &config.weekdays,
        config.local_time,
        config.time_zone.clone(),
    )?;
    let window = meeting_window(now, &schedule)?;
    let mut reported = Reported::default();
    for report in saved {
        if window.follows_draft(report.drafted_at, &schedule)? {
            reported.insert(report.evidence);
        }
    }
    let input = build_input(threads, &window, &reported);
    let reply = run(render_prompt(&config.prompt, &input)?).await?;
    let draft = match parse_reply(reply) {
        Ok(draft) => StandupDraft::Items {
            since_last_meeting: draft.since_last_meeting,
            next_work: draft.next_work,
            blockers: draft.blockers,
        },
        Err(error) => StandupDraft::Unparsed {
            problem: error.kind.to_string(),
            raw: error.raw,
        },
    };
    Ok((draft, input.reports().clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{StatusCategory, ThreadId, ThreadState, TicketKey},
        fixtures::{self, builders},
        settings::Provider,
    };
    use claims::{assert_err, assert_ok, assert_some};
    use jiff::{
        civil::{Time, Weekday},
        tz::TimeZone,
    };
    use rstest::{fixture, rstest};
    use std::{assert_matches, future::ready, path::PathBuf};

    #[fixture]
    fn config() -> StandupConfig {
        StandupConfig {
            weekdays: vec![Weekday::Monday, Weekday::Thursday],
            local_time: Time::constant(10, 0, 0, 0),
            time_zone: TimeZone::UTC,
            provider: Provider::Claude,
            cli_path: PathBuf::from("claude-must-not-run"),
            model: None,
            prompt: "Keep it short.".to_owned(),
        }
    }

    fn now() -> Timestamp {
        assert_ok!("2026-12-10T12:00:00Z".parse())
    }

    #[rstest]
    #[case::three_items(
        "1. Shipped the export\n2. Phone numbers\n3. None",
        StandupDraft::Items {
            since_last_meeting: "Shipped the export".to_owned(),
            next_work: "Phone numbers".to_owned(),
            blockers: "None".to_owned(),
        },
    )]
    #[case::wrong_shape(
        "Sure! Here is your standup.",
        StandupDraft::Unparsed {
            raw: "Sure! Here is your standup.".to_owned(),
            problem: "unexpected text on line 1".to_owned(),
        },
    )]
    #[tokio::test]
    async fn replies_become_drafts(
        config: StandupConfig,
        #[case] reply: &'static str,
        #[case] expected: StandupDraft,
    ) {
        let threads = assert_some!(fixtures::threads(now()));
        let mut prompt = String::new();
        let draft = draft(&threads, &config, Vec::new(), now(), |sent| {
            prompt = sent;
            ready(Ok(reply.to_owned()))
        })
        .await;

        assert_eq!(assert_ok!(draft).0, expected);
        assert!(prompt.starts_with("Keep it short.\n"), "{prompt}");
        assert!(prompt.contains("<standup-data>"), "{prompt}");
    }

    #[rstest]
    #[tokio::test]
    async fn runner_failures_are_reported(config: StandupConfig) {
        let error = assert_err!(
            draft::<Thread, _, _>(&[], &config, Vec::new(), now(), |_| ready(Err(
                RunError::EmptyOutput
            )))
            .await
        );
        assert_matches!(error, StandupError::Run(RunError::EmptyOutput));
    }

    #[rstest]
    #[case::saved_for_an_earlier_meeting("2026-12-07T09:00:00Z", false)]
    #[case::saved_for_the_same_meeting("2026-12-09T12:00:00Z", true)]
    #[tokio::test]
    async fn work_is_reported_until_a_standup_for_an_earlier_meeting_reported_it(
        config: StandupConfig,
        #[case] drafted_at: &str,
        #[case] reported_again: bool,
    ) {
        const DETAIL: &str = "Assigned ticket status is Done: Export all invoices";
        const EVIDENCE: &str = "ticket:APP-8 done";
        let key = assert_some!(TicketKey::parse("APP-8"));
        let done_at = assert_ok!("2026-12-09T09:00:00Z".parse());
        let thread = builders::thread(
            ThreadId::for_ticket(&key),
            "APP-8 Export",
            None,
            vec![builders::theirs(builders::ticket(
                &key,
                "Export all invoices",
                ("Done", StatusCategory::Done),
                done_at,
            ))],
            ThreadState::Settled { at: done_at },
        );
        let saved = vec![StandupReport {
            drafted_at: assert_ok!(drafted_at.parse()),
            evidence: EVIDENCE.to_owned(),
        }];
        let mut prompt = String::new();
        let (_, reports) = assert_ok!(
            draft(&[thread], &config, saved, now(), |sent| {
                prompt = sent;
                ready(Ok("1. a\n2. b\n3. c".to_owned()))
            })
            .await
        );

        assert_eq!(prompt.contains(DETAIL), reported_again, "{prompt}");
        let expected = if reported_again {
            vec![EVIDENCE]
        } else {
            vec![]
        };
        assert_eq!(reports.iter().collect::<Vec<_>>(), expected);
    }
}
