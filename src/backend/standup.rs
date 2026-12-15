use crate::{
    api::StandupDraft,
    config::StandupConfig,
    domain::Thread,
    standup::{
        Cli, MeetingSchedule, RunError, ScheduleError, build_input, meeting_window, parse_reply,
        render_prompt,
    },
};
use jiff::Timestamp;
use std::{borrow::Borrow, time::Duration};
use thiserror::Error;

/// Open work without an update for this long is reported as a blocker
const BLOCKER_AFTER: Duration = Duration::from_hours(48);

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

/// Builds the prompt for the meeting around `now` and passes it to `run`
///
/// A reply without the three expected items is returned as
/// [`StandupDraft::Unparsed`] so the user can still copy and edit it.
pub async fn draft<T, F, Fut>(
    threads: &[T],
    config: &StandupConfig,
    now: Timestamp,
    run: F,
) -> Result<StandupDraft, StandupError>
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
    let input = build_input(threads, &window, BLOCKER_AFTER);
    let reply = run(render_prompt(&input)?).await?;
    Ok(match parse_reply(reply) {
        Ok(draft) => StandupDraft::Items {
            since_last_meeting: draft.since_last_meeting,
            next_work: draft.next_work,
            blockers: draft.blockers,
        },
        Err(error) => StandupDraft::Unparsed {
            problem: error.kind.to_string(),
            raw: error.raw,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fixtures, settings::Provider};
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
        let draft = draft(&threads, &config, now(), |sent| {
            prompt = sent;
            ready(Ok(reply.to_owned()))
        })
        .await;

        assert_eq!(assert_ok!(draft), expected);
        assert!(prompt.contains("<standup-data>"), "{prompt}");
    }

    #[rstest]
    #[tokio::test]
    async fn runner_failures_are_reported(config: StandupConfig) {
        let error = assert_err!(
            draft::<Thread, _, _>(&[], &config, now(), |_| ready(Err(RunError::EmptyOutput))).await
        );
        assert_matches!(error, StandupError::Run(RunError::EmptyOutput));
    }
}
