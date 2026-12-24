use crate::api::StandupPeriod;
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

    /// The local date of `at`
    #[must_use]
    pub fn date(&self, at: Timestamp) -> Date {
        at.to_zoned_datetime(self.zone.clone()).date()
    }

    /// The meeting a draft made at `now` is for: the one on that local day,
    /// even once it has started, or else the next one
    ///
    /// # Errors
    ///
    /// Returns an error if a scheduled meeting is outside the supported calendar.
    pub fn meeting_for(&self, now: Timestamp) -> Result<Timestamp, ScheduleError> {
        let date = self.date(now);
        self.on(date)?.map_or_else(|| self.adjacent(date, true), Ok)
    }

    /// The last scheduled meeting on a day before `date`
    ///
    /// # Errors
    ///
    /// Returns an error if a scheduled meeting is outside the supported calendar.
    pub fn meeting_before(&self, date: Date) -> Result<Timestamp, ScheduleError> {
        self.adjacent(date, false)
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

/// Failure to configure or evaluate a meeting schedule
#[derive(Debug, Error)]
pub enum ScheduleError {
    #[error("a standup schedule needs at least one weekday")]
    NoWeekdays,
    #[error("could not resolve a scheduled standup")]
    Calendar(#[from] jiff::Error),
}

/// The cutoffs for the draft being prepared
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeetingWindow {
    /// Exclusive reporting start for recent work
    pub recent_start: Timestamp,
    /// Inclusive reporting end for recent work
    pub recent_end: Timestamp,
    /// Time of the request, used for current work and waiting age
    pub now: Timestamp,
}

impl MeetingWindow {
    /// The cutoffs of a draft for `period` made at `now`. Recent work ends at
    /// the meeting, or at `now` while the meeting is still ahead.
    #[must_use]
    pub fn new(period: StandupPeriod, now: Timestamp) -> Self {
        Self {
            recent_start: period.from,
            recent_end: period.to.min(now),
            now,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_err, assert_ok, assert_ok_eq};
    use rstest::{fixture, rstest};

    fn at(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    #[fixture]
    fn riga() -> MeetingSchedule {
        assert_ok!(MeetingSchedule::new(
            &[Weekday::Monday, Weekday::Thursday],
            Time::constant(10, 0, 0, 0),
            assert_ok!(TimeZone::get("Europe/Riga")),
        ))
    }

    #[rstest]
    #[case::before_todays_meeting(
        "2026-12-10T07:59:59Z",
        "2026-12-10T08:00:00Z",
        "2026-12-07T08:00:00Z"
    )]
    #[case::after_todays_meeting(
        "2026-12-10T12:00:00Z",
        "2026-12-10T08:00:00Z",
        "2026-12-07T08:00:00Z"
    )]
    #[case::on_a_day_without_one(
        "2026-12-12T12:00:00Z",
        "2026-12-14T08:00:00Z",
        "2026-12-10T08:00:00Z"
    )]
    #[case::spring_forward("2026-03-29T11:00:00Z", "2026-03-30T07:00:00Z", "2026-03-26T08:00:00Z")]
    #[case::fall_back("2026-10-25T11:00:00Z", "2026-10-26T08:00:00Z", "2026-10-22T07:00:00Z")]
    fn finds_the_meeting_to_draft_for_and_the_one_before(
        riga: MeetingSchedule,
        #[case] now: &str,
        #[case] meeting: &str,
        #[case] before: &str,
    ) {
        assert_ok_eq!(riga.meeting_for(at(now)), at(meeting));
        assert_ok_eq!(riga.meeting_before(riga.date(at(meeting))), at(before));
    }

    #[rstest]
    #[case::before_the_meeting("2026-12-10T07:30:00Z", "2026-12-10T07:30:00Z")]
    #[case::after_the_meeting("2026-12-10T09:00:00Z", "2026-12-10T08:00:00Z")]
    fn recent_work_ends_at_the_meeting_or_now(#[case] now: &str, #[case] end: &str) {
        let period = StandupPeriod {
            from: at("2026-12-07T08:00:00Z"),
            to: at("2026-12-10T08:00:00Z"),
        };
        assert_eq!(
            MeetingWindow::new(period, at(now)),
            MeetingWindow {
                recent_start: period.from,
                recent_end: at(end),
                now: at(now),
            }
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
        assert_ok_eq!(schedule.meeting_for(at(now)), at(expected));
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
        let next = assert_ok!(schedule.meeting_for(at("2011-12-30T12:00:00Z")));
        assert_eq!(next, at("2012-01-05T20:00:00Z"));
        assert_ok_eq!(
            schedule.meeting_before(schedule.date(next)),
            at("2011-12-23T20:00:00Z")
        );
    }
}
