use jiff::{
    Timestamp, ToSpan,
    civil::{Date, Time, Weekday},
    tz::TimeZone,
};
use thiserror::Error;

/// A weekly set of meetings held at the same local time
#[derive(Debug, Clone)]
pub struct MeetingSchedule {
    weekdays: Vec<Weekday>,
    time: Time,
    zone: TimeZone,
}

impl MeetingSchedule {
    /// Create a schedule for the given local weekdays and time
    ///
    /// # Errors
    ///
    /// Returns [`ScheduleError::NoWeekdays`] if the schedule is empty.
    pub fn new(weekdays: &[Weekday], time: Time, zone: TimeZone) -> Result<Self, ScheduleError> {
        if weekdays.is_empty() {
            return Err(ScheduleError::NoWeekdays);
        }
        Ok(Self {
            weekdays: weekdays.to_vec(),
            time,
            zone,
        })
    }

    /// The team's usual standup on Monday and Thursday at 10:00 in Europe/Riga
    ///
    /// # Errors
    ///
    /// Returns an error if the Europe/Riga time zone is unavailable.
    pub fn riga() -> Result<Self, ScheduleError> {
        Self::new(
            &[Weekday::Monday, Weekday::Thursday],
            Time::constant(10, 0, 0, 0),
            TimeZone::get("Europe/Riga")?,
        )
    }

    fn on(&self, date: Date) -> Result<Option<Timestamp>, ScheduleError> {
        if !self.weekdays.contains(&date.weekday()) {
            return Ok(None);
        }
        // A skipped time moves forward by the DST gap. A repeated time uses its first occurrence.
        // Skip a meeting if the offset change would move it to a different date.
        let timestamp = self
            .zone
            .to_ambiguous_timestamp(date.to_datetime(self.time))
            .compatible()?;
        Ok((timestamp.to_zoned_datetime(self.zone.clone()).date() == date).then_some(timestamp))
    }

    fn adjacent(&self, mut date: Date, forward: bool) -> Result<Timestamp, ScheduleError> {
        let step = if forward { 1.day() } else { (-1).day() };
        loop {
            date = date.checked_add(step)?;
            if let Some(meeting) = self.on(date)? {
                return Ok(meeting);
            }
        }
    }
}

impl MeetingWindow {
    /// Whether a draft made at `drafted_at` was for a meeting before the one
    /// this window is for. Drafts for the same meeting report from the same
    /// preceding meeting, however often the user drafts again. Both are
    /// placed by `schedule` as it is now, so after a change of schedule an
    /// earlier draft can count as one for the same meeting.
    ///
    /// # Errors
    ///
    /// Returns an error if a scheduled meeting is outside the supported calendar.
    pub fn follows_draft(
        &self,
        drafted_at: Timestamp,
        schedule: &MeetingSchedule,
    ) -> Result<bool, ScheduleError> {
        Ok(meeting_window(drafted_at, schedule)?.recent_start < self.recent_start)
    }
}

/// Failure to configure or evaluate a meeting schedule
#[derive(Debug, Error)]
pub enum ScheduleError {
    #[error("a standup schedule needs at least one weekday")]
    NoWeekdays,
    #[error("could not resolve a scheduled standup")]
    Calendar(#[from] jiff::Error),
}

/// Adjacent meetings and the cutoffs for the draft being prepared
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeetingWindow {
    /// The last meeting strictly before the time of the request
    pub previous: Timestamp,
    /// The first meeting at or after the time of the request
    pub next: Timestamp,
    /// Exclusive reporting start for recent work
    pub recent_start: Timestamp,
    /// Inclusive reporting end for recent work
    pub recent_end: Timestamp,
    /// Time of the request, used for current work and waiting age
    pub now: Timestamp,
}

/// Resolve the meetings around `now` using local calendar dates.
///
/// On meeting days the draft covers work for that day's meeting. Its reporting
/// window starts at the preceding meeting and stops at the earlier of the
/// scheduled meeting and `now`. On other days it covers work up to `now`.
///
/// # Errors
///
/// Returns an error if a scheduled meeting is outside the supported calendar.
pub fn meeting_window(
    now: Timestamp,
    schedule: &MeetingSchedule,
) -> Result<MeetingWindow, ScheduleError> {
    let date = now.to_zoned_datetime(schedule.zone.clone()).date();
    let today = schedule.on(date)?;
    let preceding = schedule.adjacent(date, false)?;
    let (previous, next) = match today {
        Some(meeting) if meeting < now => (meeting, schedule.adjacent(date, true)?),
        Some(meeting) => (preceding, meeting),
        None => (preceding, schedule.adjacent(date, true)?),
    };
    Ok(MeetingWindow {
        previous,
        next,
        recent_start: preceding,
        recent_end: today.map_or(now, |meeting| meeting.min(now)),
        now,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_err, assert_ok, assert_ok_eq};
    use rstest::{fixture, rstest};

    #[fixture]
    fn riga() -> MeetingSchedule {
        assert_ok!(MeetingSchedule::riga())
    }

    #[rstest]
    #[case::before_thursday(
        "2026-12-10T07:59:59Z",
        "2026-12-07T08:00:00Z",
        "2026-12-10T08:00:00Z",
        "2026-12-07T08:00:00Z",
        "2026-12-10T07:59:59Z"
    )]
    #[case::at_thursday(
        "2026-12-10T08:00:00Z",
        "2026-12-07T08:00:00Z",
        "2026-12-10T08:00:00Z",
        "2026-12-07T08:00:00Z",
        "2026-12-10T08:00:00Z"
    )]
    #[case::after_thursday(
        "2026-12-10T08:00:01Z",
        "2026-12-10T08:00:00Z",
        "2026-12-14T08:00:00Z",
        "2026-12-07T08:00:00Z",
        "2026-12-10T08:00:00Z"
    )]
    #[case::weekend(
        "2026-12-12T12:00:00Z",
        "2026-12-10T08:00:00Z",
        "2026-12-14T08:00:00Z",
        "2026-12-10T08:00:00Z",
        "2026-12-12T12:00:00Z"
    )]
    #[case::spring_forward(
        "2026-03-29T11:00:00Z",
        "2026-03-26T08:00:00Z",
        "2026-03-30T07:00:00Z",
        "2026-03-26T08:00:00Z",
        "2026-03-29T11:00:00Z"
    )]
    #[case::fall_back(
        "2026-10-25T11:00:00Z",
        "2026-10-22T07:00:00Z",
        "2026-10-26T08:00:00Z",
        "2026-10-22T07:00:00Z",
        "2026-10-25T11:00:00Z"
    )]
    fn locates_meetings_and_reporting_cutoffs(
        riga: MeetingSchedule,
        #[case] now: &str,
        #[case] previous: &str,
        #[case] next: &str,
        #[case] start: &str,
        #[case] end: &str,
    ) {
        let now = assert_ok!(now.parse());
        assert_ok_eq!(
            meeting_window(now, &riga),
            MeetingWindow {
                now,
                previous: assert_ok!(previous.parse()),
                next: assert_ok!(next.parse()),
                recent_start: assert_ok!(start.parse()),
                recent_end: assert_ok!(end.parse()),
            }
        );
    }

    #[rstest]
    #[case::before_the_last_meeting("2026-12-10T07:50:00Z", true)]
    #[case::late_on_the_day_of_the_last_meeting("2026-12-10T13:00:00Z", true)]
    #[case::earlier_for_the_same_meeting("2026-12-11T12:00:00Z", false)]
    #[case::on_the_day_of_the_same_meeting("2026-12-14T07:00:00Z", false)]
    fn tells_a_draft_for_an_earlier_meeting_from_one_drafted_again(
        riga: MeetingSchedule,
        #[case] drafted_at: &str,
        #[case] expected: bool,
    ) {
        let monday = assert_ok!(meeting_window(
            assert_ok!("2026-12-14T07:30:00Z".parse()),
            &riga
        ));
        assert_ok_eq!(
            monday.follows_draft(assert_ok!(drafted_at.parse()), &riga),
            expected
        );
    }

    #[rstest]
    #[case::gap("2026-03-28T12:00:00Z", "2026-03-29T01:30:00Z")]
    #[case::overlap("2026-10-24T12:00:00Z", "2026-10-25T00:30:00Z")]
    fn resolves_a_meeting_time_inside_a_dst_transition(#[case] now: &str, #[case] expected: &str) {
        let schedule = assert_ok!(MeetingSchedule::new(
            &[Weekday::Sunday],
            Time::constant(3, 30, 0, 0),
            assert_ok!(TimeZone::get("Europe/Riga")),
        ));
        let window = assert_ok!(meeting_window(assert_ok!(now.parse()), &schedule));
        assert_eq!(window.next, assert_ok!(expected.parse()));
    }

    #[rstest]
    fn rejects_a_schedule_without_meetings() {
        assert_err!(MeetingSchedule::new(&[], Time::MIN, TimeZone::UTC));
    }

    #[rstest]
    fn skips_a_local_date_removed_by_an_offset_change() {
        let schedule = assert_ok!(MeetingSchedule::new(
            &[Weekday::Friday],
            Time::constant(10, 0, 0, 0),
            assert_ok!(TimeZone::get("Pacific/Apia")),
        ));
        let now = assert_ok!("2011-12-30T12:00:00Z".parse());
        let window = assert_ok!(meeting_window(now, &schedule));
        assert_eq!(window.previous, assert_ok!("2011-12-23T20:00:00Z".parse()));
        assert_eq!(window.next, assert_ok!("2012-01-05T20:00:00Z".parse()));
    }
}
