use std::time::Duration;

use jiff::Timestamp;
use thiserror::Error;

use crate::api::StandupDraft;
use crate::config::StandupConfig;
use crate::domain::Thread;
use crate::standup::{
    Claude, MeetingSchedule, RunError, ScheduleError, build_input, meeting_window, parse_reply,
    render_prompt,
};

/// Open work without an update for this long is reported as a blocker
const BLOCKER_AFTER: Duration = Duration::from_hours(48);

/// How long the Claude CLI may take to answer
const CLAUDE_TIMEOUT: Duration = Duration::from_secs(90);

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

pub fn claude(config: &StandupConfig) -> Claude {
    Claude {
        executable: config.claude_path.clone(),
        model: config.model.clone(),
        timeout: CLAUDE_TIMEOUT,
    }
}

/// Builds the prompt for the meeting around `now` and passes it to `run`
///
/// A reply without the three expected items is returned as
/// [`StandupDraft::Unparsed`] so the user can still copy and edit it.
pub async fn draft<F, Fut>(
    threads: &[Thread],
    config: &StandupConfig,
    now: Timestamp,
    run: F,
) -> Result<StandupDraft, StandupError>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = Result<String, RunError>>,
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
    use std::assert_matches;
    use std::future::ready;
    use std::path::PathBuf;

    use claims::{assert_err, assert_ok, assert_some};
    use jiff::civil::{Time, Weekday};
    use jiff::tz::TimeZone;
    use rstest::{fixture, rstest};

    use super::*;
    use crate::fixtures;

    #[fixture]
    fn config() -> StandupConfig {
        StandupConfig {
            weekdays: vec![Weekday::Monday, Weekday::Thursday],
            local_time: Time::constant(10, 0, 0, 0),
            time_zone: TimeZone::UTC,
            claude_path: PathBuf::from("claude-must-not-run"),
            model: "sonnet".to_owned(),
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
        let error =
            assert_err!(draft(&[], &config, now(), |_| ready(Err(RunError::EmptyOutput))).await);
        assert_matches!(error, StandupError::Run(RunError::EmptyOutput));
    }
}
