use crate::{
    api::{
        DraftedStandup, LoadedDays, SavedStandup, StandupDraft, StandupId, StandupPeriod,
        StandupPlan, StandupStart,
    },
    backend::{ApiError, Backend},
    config::StandupConfig,
    domain::Thread,
    standup::{
        Cli, MeetingSchedule, MeetingWindow, Reported, RunError, ScheduleError, build_input,
        parse_reply, render_prompt,
    },
    store::{HeldStandup, StandupReport},
    sync::SyncError,
};
use jiff::{Timestamp, civil::Date};
use std::{borrow::Borrow, cmp::Reverse, time::Duration};
use thiserror::Error;

/// How long the CLI may take to answer
const CLI_TIMEOUT: Duration = Duration::from_secs(90);

/// How many earlier meetings a draft offers to report from
const STARTS_SHOWN: usize = 3;

/// Why a standup could not be drafted
#[derive(Debug, Error)]
pub enum StandupError {
    #[error("a standup must be after the time it reports from")]
    EmptyPeriod,
    #[error(transparent)]
    Schedule(#[from] ScheduleError),
    #[error("could not build the standup prompt")]
    Prompt(#[from] serde_json::Error),
    #[error(transparent)]
    Run(#[from] RunError),
}

impl Backend {
    /// What the next standup covers, and the one already saved for it, if any
    ///
    /// # Errors
    ///
    /// Fails without a live backend or when the standups cannot be read.
    pub async fn standup_plan(&self) -> Result<StandupPlan, ApiError> {
        let live = self.live()?;
        let held = live.store.held_standups().await.map_err(SyncError::from)?;
        let last = live.store.load_standup().await.map_err(SyncError::from)?;
        Ok(plan(
            &live.standup,
            live.loaded.clone(),
            &held,
            last,
            Timestamp::now(),
        )?)
    }

    /// Drafts a standup for `period` from the inbox and records what it
    /// reports as done
    ///
    /// # Errors
    ///
    /// Fails without a live backend, for an empty period, or when the CLI
    /// does not reply.
    pub async fn draft_standup(&self, period: StandupPeriod) -> Result<DraftedStandup, ApiError> {
        let live = self.live()?;
        let cli = cli(&live.standup);
        let snapshot = live.service.snapshot();
        let saved = live
            .store
            .standup_reports()
            .await
            .map_err(SyncError::from)?;
        let now = Timestamp::now();
        let (draft, reports) = draft(
            &snapshot.threads,
            &live.standup.prompt,
            saved,
            period,
            now,
            |prompt| async move { cli.run(&prompt).await },
        )
        .await?;
        let id = live
            .store
            .record_standup_draft(now, period, reports.iter())
            .await
            .map_err(SyncError::from)?;
        Ok(DraftedStandup { id, draft, period })
    }

    /// Saves `text` as the standup drafted as `id`, keeping the ones saved
    /// before. Later drafts then leave out what it reported as done.
    ///
    /// # Errors
    ///
    /// Fails for blank text, without a live backend, or when the standup
    /// cannot be saved.
    pub async fn save_standup(&self, id: StandupId, text: &str) -> Result<SavedStandup, ApiError> {
        let live = self.live()?;
        let text = text.trim();
        if text.is_empty() {
            return Err(ApiError::BlankStandup);
        }
        let saved = live.store.save_standup(id, text, Timestamp::now()).await;
        Ok(saved.map_err(SyncError::from)?)
    }
}

pub fn cli(config: &StandupConfig) -> Cli {
    Cli {
        provider: config.provider,
        executable: config.cli_path.clone(),
        model: config.model.clone(),
        timeout: CLI_TIMEOUT,
    }
}

/// What a standup drafted at `now` covers: from where the last one held
/// before its day stopped, or else from the scheduled meeting before it.
///
/// `last` is offered again while it is for the same day or a meeting still
/// ahead, rather than drafting over it.
pub fn plan(
    config: &StandupConfig,
    loaded: Vec<LoadedDays>,
    held: &[HeldStandup],
    last: Option<SavedStandup>,
    now: Timestamp,
) -> Result<StandupPlan, StandupError> {
    let schedule = MeetingSchedule::new(
        &config.weekdays,
        config.local_time,
        config.time_zone.clone(),
    )?;
    let to = schedule.meeting_for(now)?;
    let date = schedule.date(to);
    let last_held = held
        .iter()
        .filter(|held| schedule.date(held.meeting_at) < date)
        .max_by_key(|held| held.covered_until());
    let from = match last_held {
        Some(held) => held.covered_until(),
        None => schedule.meeting_before(date)?,
    };
    let saved = last.filter(|saved| {
        saved
            .period
            .is_some_and(|period| period.to >= now || schedule.date(period.to) >= date)
    });
    Ok(StandupPlan {
        period: StandupPeriod { from, to },
        starts: starts(&schedule, held, date, from)?,
        time_zone: config.time_zone.iana_name().unwrap_or("UTC").to_owned(),
        loaded,
        saved,
    })
}

/// The latest meetings before `date`, held or not, one per day. The one held
/// last, which reported until `last`, stays in however many were skipped.
fn starts(
    schedule: &MeetingSchedule,
    held: &[HeldStandup],
    date: Date,
    last: Timestamp,
) -> Result<Vec<StandupStart>, ScheduleError> {
    let mut starts = held
        .iter()
        .filter(|held| schedule.date(held.meeting_at) < date)
        .map(|held| StandupStart {
            meeting_at: held.meeting_at,
            from: held.covered_until(),
            held: true,
        })
        .collect::<Vec<_>>();
    let mut before = date;
    for _ in 0..STARTS_SHOWN {
        let meeting_at = schedule.meeting_before(before)?;
        before = schedule.date(meeting_at);
        starts.push(StandupStart {
            meeting_at,
            from: meeting_at,
            held: false,
        });
    }
    starts.sort_by_key(|start| {
        let day = schedule.date(start.meeting_at);
        Reverse((day, start.held, start.from))
    });
    starts.dedup_by_key(|start| schedule.date(start.meeting_at));
    let default = starts.iter().find(|start| start.from == last).copied();
    starts.truncate(STARTS_SHOWN);
    if let Some(default) = default
        && !starts.contains(&default)
    {
        starts.pop();
        starts.push(default);
    }
    Ok(starts)
}

/// Builds the prompt for `period` as of `now` and passes it to `run`.
/// Returns the draft with what it reports as done.
///
/// Work is left out when one of the `saved` standups reported it and stopped
/// at or before the start of `period`. One that covered later work does not
/// count, so drafting again for the same meeting reports the same work, and
/// so does starting before a meeting that was not held after all.
///
/// A reply without the three expected items is returned as
/// [`StandupDraft::Unparsed`] so the user can still copy and edit it.
pub async fn draft<T, F, Fut>(
    threads: &[T],
    instructions: &str,
    saved: Vec<StandupReport>,
    period: StandupPeriod,
    now: Timestamp,
    run: F,
) -> Result<(StandupDraft, Reported), StandupError>
where
    T: Borrow<Thread> + Sync,
    F: FnOnce(String) -> Fut + Send,
    Fut: Future<Output = Result<String, RunError>> + Send,
{
    if period.from >= period.to {
        return Err(StandupError::EmptyPeriod);
    }
    let window = MeetingWindow::new(period, now);
    let reported = saved
        .into_iter()
        .filter(|report| report.standup.covered_until() <= period.from)
        .map(|report| report.evidence)
        .collect::<Reported>();
    let input = build_input(threads, &window, &reported);
    let reply = run(render_prompt(instructions, &input)?).await?;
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
        api::StandupId,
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
            prompt: INSTRUCTIONS.to_owned(),
        }
    }

    const INSTRUCTIONS: &str = "Keep it short.";

    fn at(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    fn now() -> Timestamp {
        at("2026-12-10T12:00:00Z")
    }

    fn period() -> StandupPeriod {
        StandupPeriod {
            from: at("2026-12-07T10:00:00Z"),
            to: at("2026-12-10T10:00:00Z"),
        }
    }

    fn held(drafted_at: &str, meeting_at: &str) -> HeldStandup {
        HeldStandup {
            drafted_at: at(drafted_at),
            meeting_at: at(meeting_at),
        }
    }

    fn saved_for(from: &str, to: &str) -> SavedStandup {
        SavedStandup {
            id: StandupId(1),
            text: "1. Shipped".to_owned(),
            saved_at: at(from),
            period: Some(StandupPeriod {
                from: at(from),
                to: at(to),
            }),
        }
    }

    #[rstest]
    #[case::never_held(&[], "2026-12-07T10:00:00Z")]
    #[case::held_last_time(
        &[held("2026-12-07T09:50:30Z", "2026-12-07T10:00:00Z")],
        "2026-12-07T09:50:00Z",
    )]
    #[case::weeks_ago(
        &[
            held("2026-11-16T09:00:00Z", "2026-11-16T10:00:00Z"),
            held("2026-11-19T11:00:00Z", "2026-11-19T10:00:00Z"),
        ],
        "2026-11-19T10:00:00Z",
    )]
    #[case::already_saved_today(
        &[held("2026-12-10T09:00:00Z", "2026-12-10T10:00:00Z")],
        "2026-12-07T10:00:00Z",
    )]
    fn a_draft_reports_since_the_last_standup_held(
        config: StandupConfig,
        #[case] held: &[HeldStandup],
        #[case] from: &str,
    ) {
        let plan = assert_ok!(plan(&config, Vec::new(), held, None, now()));
        assert_eq!(
            plan.period,
            StandupPeriod {
                from: at(from),
                to: period().to,
            }
        );
        assert!(
            plan.starts.iter().any(|start| start.from == at(from)),
            "the default is one of the choices: {:?}",
            plan.starts
        );
    }

    #[rstest]
    fn earlier_meetings_to_report_from_include_the_skipped_ones(config: StandupConfig) {
        let start = |meeting_at, from, held| StandupStart {
            meeting_at: at(meeting_at),
            from: at(from),
            held,
        };
        let recent = [
            held("2026-12-03T09:00:00Z", "2026-12-03T10:00:00Z"),
            held("2026-12-01T09:00:00Z", "2026-12-01T10:00:00Z"),
        ];
        let plan_recent = assert_ok!(plan(&config, Vec::new(), &recent, None, now()));
        assert_eq!(
            plan_recent.starts,
            [
                start("2026-12-07T10:00:00Z", "2026-12-07T10:00:00Z", false),
                start("2026-12-03T10:00:00Z", "2026-12-03T09:00:00Z", true),
                start("2026-12-01T10:00:00Z", "2026-12-01T09:00:00Z", true),
            ]
        );

        let old = [held("2026-11-19T11:00:00Z", "2026-11-19T10:00:00Z")];
        let plan_old = assert_ok!(plan(&config, Vec::new(), &old, None, now()));
        assert_eq!(
            plan_old.starts,
            [
                start("2026-12-07T10:00:00Z", "2026-12-07T10:00:00Z", false),
                start("2026-12-03T10:00:00Z", "2026-12-03T10:00:00Z", false),
                start("2026-11-19T10:00:00Z", "2026-11-19T10:00:00Z", true),
            ]
        );
    }

    #[rstest]
    #[case::for_today("2026-12-10T10:00:00Z", true)]
    #[case::moved_earlier_today("2026-12-10T08:00:00Z", true)]
    #[case::moved_to_tomorrow("2026-12-11T10:00:00Z", true)]
    #[case::for_the_last_meeting("2026-12-07T10:00:00Z", false)]
    fn a_saved_standup_is_offered_again_only_for_its_own_meeting(
        config: StandupConfig,
        #[case] to: &str,
        #[case] offered: bool,
    ) {
        let last = saved_for("2026-12-03T10:00:00Z", to);
        let plan = assert_ok!(plan(&config, Vec::new(), &[], Some(last.clone()), now()));
        assert_eq!(plan.saved, offered.then_some(last));
    }

    #[tokio::test]
    async fn an_empty_period_is_refused() {
        let period = StandupPeriod {
            from: period().to,
            to: period().to,
        };
        let error = assert_err!(
            draft::<Thread, _, _>(&[], INSTRUCTIONS, Vec::new(), period, now(), |_| ready(Ok(
                "1. a\n2. b\n3. c".to_owned()
            )))
            .await
        );
        assert_matches!(error, StandupError::EmptyPeriod);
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
    async fn replies_become_drafts(#[case] reply: &'static str, #[case] expected: StandupDraft) {
        let threads = assert_some!(fixtures::threads(now()));
        let mut prompt = String::new();
        let draft = draft(
            &threads,
            INSTRUCTIONS,
            Vec::new(),
            period(),
            now(),
            |sent| {
                prompt = sent;
                ready(Ok(reply.to_owned()))
            },
        )
        .await;

        assert_eq!(assert_ok!(draft).0, expected);
        assert!(prompt.starts_with("Keep it short.\n"), "{prompt}");
        assert!(prompt.contains("<standup-data>"), "{prompt}");
    }

    #[rstest]
    #[tokio::test]
    async fn runner_failures_are_reported() {
        let error = assert_err!(
            draft::<Thread, _, _>(&[], INSTRUCTIONS, Vec::new(), period(), now(), |_| ready(
                Err(RunError::EmptyOutput)
            ))
            .await
        );
        assert_matches!(error, StandupError::Run(RunError::EmptyOutput));
    }

    #[rstest]
    #[case::by_the_standup_before(held("2026-12-07T09:00:00Z", "2026-12-07T10:00:00Z"), false)]
    #[case::by_a_draft_for_the_same_meeting(
        held("2026-12-09T12:00:00Z", "2026-12-10T10:00:00Z"),
        true
    )]
    #[case::for_a_meeting_after_the_chosen_start(
        held("2026-12-08T09:00:00Z", "2026-12-08T10:00:00Z"),
        true
    )]
    #[tokio::test]
    async fn work_is_reported_until_a_standup_before_the_period_reported_it(
        #[case] standup: HeldStandup,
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
            standup,
            evidence: EVIDENCE.to_owned(),
        }];
        let mut prompt = String::new();
        let (_, reports) = assert_ok!(
            draft(&[thread], INSTRUCTIONS, saved, period(), now(), |sent| {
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
