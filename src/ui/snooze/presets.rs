//! Snooze presets and the times they wake, ported from t3code's
//! `packages/client-runtime/src/state/threadSettled.ts`, the presets in
//! `packages/contracts/src/settings.ts`, and the editor helpers in
//! `apps/web/src/components/settings/SnoozePresetsSettings.{logic.ts,tsx}`
//! (<https://github.com/pingdotgg/t3code>, commit
//! c9d2e740b7675904f93bc10270b5ab4617d1a18e).
//!
//! MIT License
//!
//! Copyright (c) 2026 T3 Tools Inc.
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in all
//! copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
//! SOFTWARE.

use jiff::{
    SignedDuration, Span, Timestamp, ZonedDateTime,
    civil::{Date, Time, Weekday},
    tz::AmbiguousOffset,
};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fmt};

/// The most options a snooze menu lists, besides Indefinitely and Custom.
pub const MAX_PRESETS: usize = 8;
/// The longest duration preset: 30 days.
pub const MAX_PRESET_MINUTES: u32 = 30 * 24 * 60;

/// A wake so far out it never comes; the item stays snoozed until it changes
/// or the user reopens it. 9999-12-30, near the end of [`Timestamp`]'s range.
pub const INDEFINITE_UNTIL: Timestamp = Timestamp::constant(253_402_128_000, 0);

/// Whether a snooze lasts until the user wakes the item by hand.
#[must_use]
pub fn is_indefinite(until: Timestamp) -> bool {
    until >= INDEFINITE_UNTIL
}

/// The day a set-time preset wakes. A weekday is its next occurrence after
/// today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresetDay {
    Today,
    Tomorrow,
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl PresetDay {
    pub const ALL: [Self; 9] = [
        Self::Today,
        Self::Tomorrow,
        Self::Monday,
        Self::Tuesday,
        Self::Wednesday,
        Self::Thursday,
        Self::Friday,
        Self::Saturday,
        Self::Sunday,
    ];

    const fn weekday(self) -> Option<Weekday> {
        match self {
            Self::Today | Self::Tomorrow => None,
            Self::Monday => Some(Weekday::Monday),
            Self::Tuesday => Some(Weekday::Tuesday),
            Self::Wednesday => Some(Weekday::Wednesday),
            Self::Thursday => Some(Weekday::Thursday),
            Self::Friday => Some(Weekday::Friday),
            Self::Saturday => Some(Weekday::Saturday),
            Self::Sunday => Some(Weekday::Sunday),
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Tomorrow => "Tomorrow",
            Self::Monday => "Monday",
            Self::Tuesday => "Tuesday",
            Self::Wednesday => "Wednesday",
            Self::Thursday => "Thursday",
            Self::Friday => "Friday",
            Self::Saturday => "Saturday",
            Self::Sunday => "Sunday",
        }
    }

    /// The stored name, as in `"monday"`
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::Tomorrow => "tomorrow",
            Self::Monday => "monday",
            Self::Tuesday => "tuesday",
            Self::Wednesday => "wednesday",
            Self::Thursday => "thursday",
            Self::Friday => "friday",
            Self::Saturday => "saturday",
            Self::Sunday => "sunday",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|day| day.key() == key)
    }

    /// Days from `today` until this day: a weekday that is today means next
    /// week's.
    const fn days_ahead(self, today: Weekday) -> i8 {
        match (self, self.weekday()) {
            (Self::Today, _) => 0,
            (Self::Tomorrow, _) => 1,
            (_, Some(weekday)) => match weekday.since(today) {
                0 => 7,
                days => days,
            },
            (_, None) => 0,
        }
    }
}

/// A local time of day, stored as `HH:MM`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TimeOfDay {
    hour: i8,
    minute: i8,
}

impl TimeOfDay {
    const fn constant(hour: i8, minute: i8) -> Self {
        Self { hour, minute }
    }

    /// Reads `HH:MM` with a 24-hour clock, and nothing looser.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (hour, minute) = text.split_once(':')?;
        let two_digits = |part: &str| part.len() == 2 && part.bytes().all(|b| b.is_ascii_digit());
        if !two_digits(hour) || !two_digits(minute) {
            return None;
        }
        let hour: i8 = hour.parse().ok()?;
        let minute: i8 = minute.parse().ok()?;
        ((0..24).contains(&hour) && (0..60).contains(&minute)).then_some(Self { hour, minute })
    }

    #[must_use]
    pub const fn hour(self) -> i8 {
        self.hour
    }

    const fn to_time(self) -> Time {
        Time::constant(self.hour, self.minute, 0, 0)
    }
}

/// 09:00, where a new set-time row starts
impl Default for TimeOfDay {
    fn default() -> Self {
        Self::constant(9, 0)
    }
}

impl fmt::Display for TimeOfDay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

impl TryFrom<String> for TimeOfDay {
    type Error = String;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::parse(&text).ok_or_else(|| format!("{text:?} is not a time like 09:00"))
    }
}

impl From<TimeOfDay> for String {
    fn from(time: TimeOfDay) -> Self {
        time.to_string()
    }
}

/// One option in the snooze menu. `After` wakes a fixed time from now; `At`
/// wakes at a local time on a day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SnoozePreset {
    After { minutes: u32 },
    At { day: PresetDay, time: TimeOfDay },
}

/// The presets a new install starts with.
pub const DEFAULT_PRESETS: [SnoozePreset; 5] = [
    SnoozePreset::After { minutes: 60 },
    SnoozePreset::After { minutes: 180 },
    SnoozePreset::At {
        day: PresetDay::Today,
        time: TimeOfDay::constant(18, 0),
    },
    SnoozePreset::At {
        day: PresetDay::Tomorrow,
        time: TimeOfDay::constant(9, 0),
    },
    SnoozePreset::At {
        day: PresetDay::Monday,
        time: TimeOfDay::constant(9, 0),
    },
];

/// Offered in order when adding an option, skipping any already listed.
const ADD_CANDIDATES: [SnoozePreset; 8] = [
    DEFAULT_PRESETS[0],
    DEFAULT_PRESETS[1],
    DEFAULT_PRESETS[2],
    DEFAULT_PRESETS[3],
    DEFAULT_PRESETS[4],
    SnoozePreset::After { minutes: 30 },
    SnoozePreset::At {
        day: PresetDay::Saturday,
        time: TimeOfDay::constant(9, 0),
    },
    SnoozePreset::After { minutes: 24 * 60 },
];

impl SnoozePreset {
    /// Identifies the preset in a menu, as in `after:60` or `at:today:18:00`
    #[must_use]
    pub fn id(self) -> String {
        match self {
            Self::After { minutes } => format!("after:{minutes}"),
            Self::At { day, time } => format!("at:{}:{time}", day.key()),
        }
    }

    const fn is_valid(self) -> bool {
        match self {
            Self::After { minutes } => minutes >= 1 && minutes <= MAX_PRESET_MINUTES,
            Self::At { .. } => true,
        }
    }
}

/// Keeps the presets a stored list may hold: valid durations, and no more
/// than [`MAX_PRESETS`].
#[must_use]
pub fn sanitize(presets: Vec<SnoozePreset>) -> Vec<SnoozePreset> {
    presets
        .into_iter()
        .filter(|preset| preset.is_valid())
        .take(MAX_PRESETS)
        .collect()
}

/// A unit for duration presets and the custom duration
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurationUnit {
    Minutes,
    Hours,
    Days,
}

impl DurationUnit {
    pub const ALL: [Self; 3] = [Self::Minutes, Self::Hours, Self::Days];

    #[must_use]
    pub const fn minutes(self) -> u32 {
        match self {
            Self::Minutes => 1,
            Self::Hours => 60,
            Self::Days => 24 * 60,
        }
    }

    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Minutes => "minutes",
            Self::Hours => "hours",
            Self::Days => "days",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|unit| unit.key() == key)
    }

    /// The unit's name for `count` of it, as in `hour` or `hours`
    #[must_use]
    pub const fn name(self, count: u32) -> &'static str {
        match (self, count) {
            (Self::Minutes, 1) => "minute",
            (Self::Minutes, _) => "minutes",
            (Self::Hours, 1) => "hour",
            (Self::Hours, _) => "hours",
            (Self::Days, 1) => "day",
            (Self::Days, _) => "days",
        }
    }
}

/// `minutes` in the largest unit that divides it evenly.
#[must_use]
pub fn split_minutes(minutes: u32) -> (u32, DurationUnit) {
    [DurationUnit::Days, DurationUnit::Hours]
        .into_iter()
        .find(|unit| minutes.is_multiple_of(unit.minutes()))
        .map_or((minutes, DurationUnit::Minutes), |unit| {
            (
                minutes.checked_div(unit.minutes()).unwrap_or_default(),
                unit,
            )
        })
}

/// A menu row for a preset, resolved against the clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnoozeOption {
    pub id: String,
    /// What the option is, as in `In 3 hours` or `Next week`
    pub label: String,
    /// When it wakes, as in `18:00` or `Mon 09:00`; empty for Indefinitely
    pub when: String,
    pub until: Timestamp,
}

/// The always-present last preset that snoozes until woken by hand.
#[must_use]
pub fn indefinite() -> SnoozeOption {
    SnoozeOption {
        id: "indefinite".to_owned(),
        label: "Indefinitely".to_owned(),
        when: String::new(),
        until: INDEFINITE_UNTIL,
    }
}

/// `"In 3 hours"`, `"In 90 minutes"`, `"In 2 days"`: the largest unit that
/// divides evenly.
fn duration_label(minutes: u32) -> String {
    let (count, unit) = split_minutes(minutes);
    format!("In {count} {}", unit.name(count))
}

/// Labels follow the actual day gap, so a Monday option on a Sunday reads
/// `Tomorrow`.
fn preset_label(preset: SnoozePreset, days_ahead: i8) -> String {
    let label = match preset {
        SnoozePreset::After { minutes } => return duration_label(minutes),
        SnoozePreset::At { time, .. } if days_ahead == 0 => match time.hour() {
            ..12 => "This morning",
            12..17 => "This afternoon",
            _ => "This evening",
        },
        SnoozePreset::At { .. } if days_ahead == 1 => "Tomorrow",
        SnoozePreset::At {
            day: PresetDay::Monday,
            ..
        } => "Next week",
        SnoozePreset::At { day, .. } if days_ahead == 7 => return format!("Next {}", day.label()),
        SnoozePreset::At { day, .. } => day.label(),
    };
    label.to_owned()
}

/// When `preset` wakes from `now`, or `None` for a set time that has passed
/// today. Set times advance by calendar days, so they keep their local time
/// across daylight saving changes; a time skipped by a change wakes as late
/// as the change moved it, and a repeated time wakes at its first occurrence.
#[must_use]
pub fn resolve(preset: SnoozePreset, now: &ZonedDateTime) -> Option<SnoozeOption> {
    let zone = now.time_zone().clone();
    let (until, days_ahead) = match preset {
        SnoozePreset::After { minutes } => {
            let length = SignedDuration::from_mins(i64::from(minutes));
            (now.timestamp().checked_add(length).ok()?, 0)
        }
        SnoozePreset::At { day, time } => {
            let days_ahead = day.days_ahead(now.weekday());
            let date = now
                .date()
                .checked_add(Span::new().days(i64::from(days_ahead)))
                .ok()?;
            let wake = date
                .to_datetime(time.to_time())
                .to_zoned_datetime(zone.clone())
                .ok()?
                .timestamp();
            if wake <= now.timestamp() {
                return None;
            }
            (wake, days_ahead)
        }
    };
    let wake = until.to_zoned_datetime(zone);
    // Durations and "Next week" do not name the wake day, so a wake on
    // another day shows it.
    let label_names_day = match preset {
        SnoozePreset::After { .. } => false,
        SnoozePreset::At { day, .. } => !(days_ahead > 1 && day == PresetDay::Monday),
    };
    let time = wake.strftime("%H:%M").to_string();
    let when = if label_names_day || wake.date() == now.date() {
        time
    } else {
        format!("{} {time}", wake.strftime("%a"))
    };
    Some(SnoozeOption {
        id: preset.id(),
        label: preset_label(preset, days_ahead),
        when,
        until,
    })
}

/// Counts clock minutes, so a duration, which keeps the clock's seconds, and
/// a set time in the same minute tie.
fn wake_minute(until: Timestamp) -> i64 {
    until.as_second().div_euclid(60)
}

/// The snooze menu: soonest first, one row per wake minute, then
/// Indefinitely. Of options that wake in the same minute, the first in
/// `presets` stays.
#[must_use]
pub fn resolve_all(presets: &[SnoozePreset], now: &ZonedDateTime) -> Vec<SnoozeOption> {
    let mut options = presets
        .iter()
        .filter_map(|&preset| resolve(preset, now))
        .collect::<Vec<_>>();
    options.sort_by_key(|option| wake_minute(option.until));
    let mut seen = HashSet::new();
    options.retain(|option| seen.insert(wake_minute(option.until)));
    options.push(indefinite());
    options
}

/// The option the user picked from `shown`, the menu as it was drawn. A
/// duration starts at the pick, so it resolves again from its preset; a set
/// time keeps the shown wake, which a day change would otherwise shift, and
/// is gone once that wake has passed.
#[must_use]
pub fn pick(
    shown: &[SnoozeOption],
    id: &str,
    presets: &[SnoozePreset],
    now: &ZonedDateTime,
) -> Option<SnoozeOption> {
    let duration = presets
        .iter()
        .find(|preset| matches!(preset, SnoozePreset::After { .. }) && preset.id() == id);
    if let Some(option) = duration.and_then(|&preset| resolve(preset, now)) {
        return Some(option);
    }
    shown
        .iter()
        .find(|option| option.id == id && option.until > now.timestamp())
        .cloned()
}

/// What the custom snooze dialog asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomSnooze<'a> {
    /// A local date as `YYYY-MM-DD` and time as `HH:MM`, as date and time
    /// inputs give them
    Date { date: &'a str, time: &'a str },
    /// A positive amount of `unit`, possibly fractional
    Duration { amount: &'a str, unit: DurationUnit },
}

/// When a custom snooze wakes, or `None` unless the input names a valid time
/// after `now`. A local time that a daylight saving change skips does not
/// exist and is refused; a repeated one wakes at its first occurrence. A day
/// is 24 hours.
#[must_use]
pub fn resolve_custom(input: CustomSnooze<'_>, now: &ZonedDateTime) -> Option<Timestamp> {
    let wake = match input {
        CustomSnooze::Duration { amount, unit } => {
            let amount: f64 = amount.trim().parse().ok()?;
            if !amount.is_finite() || amount <= 0.0 {
                return None;
            }
            let seconds = amount * f64::from(unit.minutes()) * 60.0;
            let length = SignedDuration::try_from_secs_f64(seconds).ok()?;
            now.timestamp().checked_add(length).ok()?
        }
        CustomSnooze::Date { date, time } => {
            let date = parse_date(date)?;
            let time = TimeOfDay::parse(time)?;
            let local = now
                .time_zone()
                .to_ambiguous_zoned_datetime(date.to_datetime(time.to_time()));
            if matches!(local.offset(), AmbiguousOffset::Gap { .. }) {
                return None;
            }
            local.compatible().ok()?.timestamp()
        }
    };
    (wake > now.timestamp() && wake < INDEFINITE_UNTIL).then_some(wake)
}

/// Reads `YYYY-MM-DD`, refusing dates that do not exist such as Feb 30.
fn parse_date(text: &str) -> Option<Date> {
    let shaped = text.len() == 10
        && text.char_indices().all(|(index, character)| match index {
            4 | 7 => character == '-',
            _ => character.is_ascii_digit(),
        });
    if !shaped {
        return None;
    }
    text.parse().ok()
}

/// What a row of the presets editor shows beside its fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowPreview {
    /// The row as the menu lists it
    Menu { label: String, when: String },
    /// A set time for today that has passed, so the menu leaves it out
    Passed,
    /// The same preset as a row above
    Duplicate,
    /// Wakes at the same time as a row above
    SameTime,
}

impl RowPreview {
    /// The note for a row the menu does not list
    #[must_use]
    pub const fn note(&self) -> Option<&'static str> {
        match self {
            Self::Menu { .. } => None,
            Self::Passed => Some("Passed for today"),
            Self::Duplicate => Some("Duplicate of an option above"),
            Self::SameTime => Some("Same time as an option above"),
        }
    }
}

/// Each editor row's preview, in the order of `presets`. A row matches only
/// rows above it that the menu lists, and wakes tie by minute, as in
/// [`resolve_all`].
#[must_use]
pub fn previews(presets: &[SnoozePreset], now: &ZonedDateTime) -> Vec<RowPreview> {
    let mut seen_ids = HashSet::new();
    let mut seen_wakes = HashSet::new();
    presets
        .iter()
        .map(|&preset| {
            let Some(option) = resolve(preset, now) else {
                return RowPreview::Passed;
            };
            if seen_ids.contains(&option.id) {
                return RowPreview::Duplicate;
            }
            if seen_wakes.contains(&wake_minute(option.until)) {
                return RowPreview::SameTime;
            }
            seen_ids.insert(option.id);
            seen_wakes.insert(wake_minute(option.until));
            RowPreview::Menu {
                label: option.label,
                when: option.when,
            }
        })
        .collect()
}

/// The menu as one line, as in `In 1 hour · Tomorrow · Indefinitely`. A label
/// the menu repeats carries its wake time.
#[must_use]
pub fn menu_summary(presets: &[SnoozePreset], now: &ZonedDateTime) -> String {
    let options = resolve_all(presets, now);
    let repeated = |label: &str| {
        options
            .iter()
            .filter(|option| option.label == label)
            .nth(1)
            .is_some()
    };
    options
        .iter()
        .map(|option| {
            if repeated(&option.label) {
                format!("{} {}", option.label, option.when)
            } else {
                option.label.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Orders editor rows the way the menu lists them: soonest wake first, then
/// rows with no wake right now (a passed `Today`). Ties keep their order.
pub fn sort_rows<K>(rows: &mut [(K, SnoozePreset)], now: &ZonedDateTime) {
    rows.sort_by_cached_key(|(_, preset)| {
        let wake = resolve(*preset, now).map(|option| option.until);
        (wake.is_none(), wake)
    });
}

/// Whether two lists offer the same presets. Order is only display order.
#[must_use]
pub fn same_presets(left: &[SnoozePreset], right: &[SnoozePreset]) -> bool {
    let ids = |presets: &[SnoozePreset]| {
        let mut ids = presets.iter().map(|preset| preset.id()).collect::<Vec<_>>();
        ids.sort_unstable();
        ids
    };
    ids(left) == ids(right)
}

/// The preset an added row starts as: the first suggestion not yet listed.
#[must_use]
pub fn next_candidate(presets: &[SnoozePreset]) -> SnoozePreset {
    let used = presets
        .iter()
        .map(|preset| preset.id())
        .collect::<HashSet<_>>();
    ADD_CANDIDATES
        .into_iter()
        .find(|candidate| !used.contains(&candidate.id()))
        .unwrap_or(SnoozePreset::After { minutes: 60 })
}

/// The Undo toast's text for a snooze until `until`.
#[must_use]
pub fn snoozed_text(until: Timestamp, now: &ZonedDateTime) -> String {
    if is_indefinite(until) {
        return "Snoozed indefinitely".to_owned();
    }
    format!("Snoozed until {}", wake_text(until, now))
}

/// The Undo toast's text for a wait with a reminder at `remind_at`.
#[must_use]
pub fn reminder_text(remind_at: Timestamp, now: &ZonedDateTime) -> String {
    format!("Waiting, reminder {}", wake_text(remind_at, now))
}

/// `until` as the menu shows a wake: a time today, a weekday and time this
/// week, or a date and time.
fn wake_text(until: Timestamp, now: &ZonedDateTime) -> String {
    let wake = until.to_zoned_datetime(now.time_zone().clone());
    // Between dates, a span's largest unit is days.
    let days_away = now
        .date()
        .until(wake.date())
        .map_or(i32::MAX, |span| span.get_days());
    let format = match days_away {
        0 => "%H:%M",
        1..7 => "%a %H:%M",
        _ => "%b %-d %H:%M",
    };
    wake.strftime(format).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_none, assert_ok, assert_some, assert_some_eq};
    use jiff::tz::TimeZone;
    use rstest::rstest;

    const RIGA: &str = "Europe/Riga";
    const NEW_YORK: &str = "America/New_York";

    /// `local` in `zone`, as the clock the menu reads
    fn at(local: &str, zone: &str) -> ZonedDateTime {
        let zone = assert_ok!(TimeZone::get(zone));
        let local: jiff::civil::DateTime = assert_ok!(local.parse());
        assert_ok!(local.to_zoned_datetime(zone))
    }

    fn ts(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    fn after(minutes: u32) -> SnoozePreset {
        SnoozePreset::After { minutes }
    }

    fn on(day: PresetDay, time: &str) -> SnoozePreset {
        SnoozePreset::At {
            day,
            time: assert_some!(TimeOfDay::parse(time)),
        }
    }

    /// The menu as `label when` lines, without Indefinitely
    fn menu(presets: &[SnoozePreset], now: &ZonedDateTime) -> Vec<String> {
        let options = resolve_all(presets, now);
        assert_eq!(options.last(), Some(&indefinite()));
        options
            .iter()
            .filter(|option| option.id != "indefinite")
            .map(|option| format!("{} {}", option.label, option.when))
            .collect()
    }

    #[rstest]
    // Wednesday mid-morning: every default is ahead.
    #[case::wednesday_morning(
        "2026-12-09T10:00",
        &["In 1 hour 11:00", "In 3 hours 13:00", "This evening 18:00", "Tomorrow 09:00", "Next week Mon 09:00"],
    )]
    // Late in the day "today" has passed, and a duration past midnight names its day.
    #[case::late_evening(
        "2026-12-09T22:30",
        &["In 1 hour 23:30", "In 3 hours Thu 01:30", "Tomorrow 09:00", "Next week Mon 09:00"],
    )]
    // On Sunday the Monday preset is tomorrow and wakes with the tomorrow preset, which comes first.
    #[case::sunday(
        "2026-12-13T10:00",
        &["In 1 hour 11:00", "In 3 hours 13:00", "This evening 18:00", "Tomorrow 09:00"],
    )]
    // On Monday morning the Monday preset means next week's.
    #[case::monday_before_nine(
        "2026-12-14T08:00",
        &["In 1 hour 09:00", "In 3 hours 11:00", "This evening 18:00", "Tomorrow 09:00", "Next week Mon 09:00"],
    )]
    fn default_menu_lists_soonest_first(#[case] now: &str, #[case] expected: &[&str]) {
        assert_eq!(menu(&DEFAULT_PRESETS, &at(now, RIGA)), expected);
    }

    #[test]
    fn custom_presets_list_soonest_first_and_name_the_day_when_the_label_does_not() {
        // Wednesday 20:00, as in t3code's test.
        let presets = [
            on(PresetDay::Monday, "18:00"),
            on(PresetDay::Tomorrow, "21:00"),
            after(360),
            after(180),
        ];
        assert_eq!(
            menu(&presets, &at("2026-04-08T20:00", NEW_YORK)),
            [
                "In 3 hours 23:00",
                "In 6 hours Thu 02:00",
                "Tomorrow 21:00",
                "Next week Mon 18:00"
            ]
        );
    }

    #[rstest]
    #[case::later_this_week("2026-12-09T10:00", "Friday 09:00")]
    #[case::same_weekday_is_next_week("2026-12-11T08:00", "Next Friday 09:00")]
    #[case::day_before_is_tomorrow("2026-12-10T10:00", "Tomorrow 09:00")]
    fn weekday_presets_say_how_far_the_day_is(#[case] now: &str, #[case] expected: &str) {
        assert_eq!(
            menu(&[on(PresetDay::Friday, "09:00")], &at(now, RIGA)),
            [expected]
        );
    }

    #[rstest]
    #[case::morning("08:00", "This morning")]
    #[case::afternoon("12:00", "This afternoon")]
    #[case::evening("17:00", "This evening")]
    fn today_presets_name_the_part_of_the_day(#[case] time: &str, #[case] expected: &str) {
        let option = assert_some!(resolve(
            on(PresetDay::Today, time),
            &at("2026-12-09T06:00", RIGA)
        ));
        assert_eq!(option.label, expected);
    }

    #[rstest]
    #[case::a_minute_before("2026-12-09T17:59:30", true)]
    #[case::at_the_time("2026-12-09T18:00", false)]
    #[case::after_it("2026-12-09T23:59", false)]
    fn later_today_leaves_once_its_time_passes(#[case] now: &str, #[case] listed: bool) {
        let option = resolve(on(PresetDay::Today, "18:00"), &at(now, RIGA));
        assert_eq!(option.is_some(), listed, "{option:?}");
    }

    #[test]
    fn a_duration_and_a_set_time_in_the_same_minute_keep_the_first_in_settings() {
        // In 1 hour wakes at 18:00:20, the same minute as This evening.
        let options = resolve_all(&DEFAULT_PRESETS, &at("2026-12-09T17:00:20", RIGA));
        let ids = options
            .iter()
            .map(|option| option.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            ids,
            [
                "after:60",
                "after:180",
                "at:tomorrow:09:00",
                "at:monday:09:00",
                "indefinite"
            ]
        );
    }

    #[rstest]
    #[case::minutes(90, "In 90 minutes")]
    #[case::one_hour(60, "In 1 hour")]
    #[case::hours(180, "In 3 hours")]
    #[case::one_day(24 * 60, "In 1 day")]
    #[case::days(2 * 24 * 60, "In 2 days")]
    fn durations_read_in_the_largest_even_unit(#[case] minutes: u32, #[case] expected: &str) {
        let option = assert_some!(resolve(after(minutes), &at("2026-12-09T10:00", RIGA)));
        assert_eq!(option.label, expected);
    }

    // Riga moves from 03:00 EET to 04:00 EEST on 2027-03-28 and from 04:00
    // EEST back to 03:00 EET on 2026-10-25.
    #[rstest]
    // A calendar day ahead, not 24 hours: the spring-forward day is 23 hours long.
    #[case::tomorrow_across_spring_forward(
        "2027-03-27T23:30",
        on(PresetDay::Tomorrow, "09:00"),
        "2027-03-28T06:00:00Z"
    )]
    #[case::tomorrow_across_fall_back(
        "2026-10-24T23:30",
        on(PresetDay::Tomorrow, "09:00"),
        "2026-10-25T07:00:00Z"
    )]
    // 03:30 does not exist that day; the clock already reads 04:30 then.
    #[case::skipped_time(
        "2027-03-28T00:30",
        on(PresetDay::Today, "03:30"),
        "2027-03-28T01:30:00Z"
    )]
    // 03:30 happens twice; the first one, still in summer time, wins.
    #[case::repeated_time(
        "2026-10-25T00:30",
        on(PresetDay::Today, "03:30"),
        "2026-10-25T00:30:00Z"
    )]
    // Durations are elapsed time, whatever the clock does.
    #[case::duration_across_spring_forward("2027-03-28T01:30", after(180), "2027-03-28T02:30:00Z")]
    fn set_times_keep_their_local_time_across_daylight_saving(
        #[case] now: &str,
        #[case] preset: SnoozePreset,
        #[case] expected: &str,
    ) {
        let option = assert_some!(resolve(preset, &at(now, RIGA)));
        assert_eq!(option.until, ts(expected));
    }

    #[test]
    fn a_duration_across_spring_forward_shows_the_new_clock_time() {
        let option = assert_some!(resolve(after(180), &at("2027-03-28T01:30", RIGA)));
        assert_eq!(
            (option.label.as_str(), option.when.as_str()),
            ("In 3 hours", "05:30")
        );
    }

    #[test]
    fn picking_a_duration_starts_it_at_the_pick() {
        let shown = resolve_all(&DEFAULT_PRESETS, &at("2026-12-09T10:00", RIGA));
        let later = at("2026-12-09T10:05", RIGA);
        let picked = assert_some!(pick(&shown, "after:60", &DEFAULT_PRESETS, &later));
        assert_eq!(picked.until, ts("2026-12-09T09:05:00Z"));
    }

    #[test]
    fn picking_a_set_time_keeps_the_wake_the_menu_showed() {
        // Drawn before midnight, picked after: still the Thursday morning shown.
        let shown = resolve_all(&DEFAULT_PRESETS, &at("2026-12-09T23:59", RIGA));
        let after_midnight = at("2026-12-10T00:01", RIGA);
        let picked = assert_some!(pick(
            &shown,
            "at:tomorrow:09:00",
            &DEFAULT_PRESETS,
            &after_midnight
        ));
        assert_eq!(picked.until, ts("2026-12-10T07:00:00Z"));
    }

    #[test]
    fn picking_a_set_time_that_has_passed_gives_nothing() {
        let shown = resolve_all(&DEFAULT_PRESETS, &at("2026-12-09T17:59", RIGA));
        let too_late = at("2026-12-09T18:01", RIGA);
        assert_none!(pick(&shown, "at:today:18:00", &DEFAULT_PRESETS, &too_late));
    }

    #[test]
    fn indefinitely_is_always_last_and_never_wakes() {
        let options = resolve_all(&[], &at("2026-12-09T10:00", RIGA));
        assert_eq!(options, [indefinite()]);
        assert!(is_indefinite(INDEFINITE_UNTIL));
        assert_eq!(INDEFINITE_UNTIL, ts("9999-12-30T00:00:00Z"));
    }

    #[rstest]
    #[case::date("2026-09-14", "15:00", Some("2026-09-14T19:00:00Z"))]
    #[case::now_is_not_future("2026-09-14", "14:30", None)]
    #[case::past("2026-09-13", "15:00", None)]
    #[case::rolled_over_date("2026-02-30", "09:00", None)]
    #[case::loose_date("2026-9-14", "15:00", None)]
    #[case::loose_time("2026-09-14", "3:00", None)]
    #[case::out_of_range_time("2026-09-14", "24:00", None)]
    #[case::empty("", "", None)]
    // 02:30 does not exist in New York on 2027-03-14.
    #[case::skipped_time("2027-03-14", "02:30", None)]
    // 01:30 happens twice on 2026-11-01; the first is still daylight time.
    #[case::repeated_time("2026-11-01", "01:30", Some("2026-11-01T05:30:00Z"))]
    fn custom_dates_must_exist_and_be_ahead(
        #[case] date: &str,
        #[case] time: &str,
        #[case] expected: Option<&str>,
    ) {
        let now = at("2026-09-14T14:30", NEW_YORK);
        let wake = resolve_custom(CustomSnooze::Date { date, time }, &now);
        assert_eq!(wake, expected.map(ts));
    }

    #[rstest]
    #[case::fractional_hours("1.5", DurationUnit::Hours, Some("2026-09-14T20:00:00Z"))]
    #[case::minutes("45", DurationUnit::Minutes, Some("2026-09-14T19:15:00Z"))]
    // A day is 24 hours, also across a clock change.
    #[case::days("60", DurationUnit::Days, Some("2026-11-13T18:30:00Z"))]
    #[case::zero("0", DurationUnit::Hours, None)]
    #[case::negative("-2", DurationUnit::Hours, None)]
    #[case::not_a_number("two", DurationUnit::Hours, None)]
    #[case::empty("", DurationUnit::Hours, None)]
    #[case::infinite("inf", DurationUnit::Hours, None)]
    #[case::beyond_the_calendar("1e12", DurationUnit::Days, None)]
    fn custom_durations_must_be_positive(
        #[case] amount: &str,
        #[case] unit: DurationUnit,
        #[case] expected: Option<&str>,
    ) {
        let now = at("2026-09-14T14:30", NEW_YORK);
        let wake = resolve_custom(CustomSnooze::Duration { amount, unit }, &now);
        assert_eq!(wake, expected.map(ts));
    }

    #[test]
    fn stored_presets_read_as_t3code_writes_them() {
        let stored = r#"[
            {"kind":"after","minutes":60},
            {"kind":"at","day":"monday","time":"09:00"}
        ]"#;
        let presets: Vec<SnoozePreset> = assert_ok!(serde_json::from_str(stored));
        assert_eq!(presets, [after(60), on(PresetDay::Monday, "09:00")]);
        let written = assert_ok!(serde_json::to_string(&presets));
        assert_eq!(
            written,
            r#"[{"kind":"after","minutes":60},{"kind":"at","day":"monday","time":"09:00"}]"#
        );
    }

    #[rstest]
    #[case::loose_time(r#"[{"kind":"at","day":"monday","time":"9:00"}]"#)]
    #[case::unknown_day(r#"[{"kind":"at","day":"someday","time":"09:00"}]"#)]
    #[case::unknown_kind(r#"[{"kind":"never"}]"#)]
    fn malformed_stored_presets_are_refused(#[case] stored: &str) {
        claims::assert_err!(serde_json::from_str::<Vec<SnoozePreset>>(stored));
    }

    #[test]
    fn sanitize_drops_out_of_range_durations_and_extra_rows() {
        let mut stored = vec![after(0), after(MAX_PRESET_MINUTES + 1)];
        stored.extend((1..=10).map(after));
        let kept = sanitize(stored);
        assert_eq!(kept.len(), MAX_PRESETS);
        assert_some_eq!(kept.first(), &after(1));
    }

    #[test]
    fn previews_name_rows_the_menu_leaves_out() {
        let presets = [
            on(PresetDay::Today, "09:00"),
            after(60),
            after(60),
            on(PresetDay::Tomorrow, "09:00"),
            on(PresetDay::Thursday, "09:00"),
        ];
        let previews = previews(&presets, &at("2026-12-09T10:00", RIGA));
        assert_eq!(
            previews,
            [
                RowPreview::Passed,
                RowPreview::Menu {
                    label: "In 1 hour".to_owned(),
                    when: "11:00".to_owned()
                },
                RowPreview::Duplicate,
                RowPreview::Menu {
                    label: "Tomorrow".to_owned(),
                    when: "09:00".to_owned()
                },
                RowPreview::SameTime,
            ]
        );
    }

    #[test]
    fn previews_tie_wakes_by_minute_as_the_menu_does() {
        // In 1 hour wakes at 11:00:30, which the menu folds into Today 11:00.
        let presets = [after(60), on(PresetDay::Today, "11:00")];
        let now = at("2026-12-09T10:00:30", RIGA);
        assert_eq!(previews(&presets, &now)[1], RowPreview::SameTime);
        assert_eq!(menu_summary(&presets, &now), "In 1 hour · Indefinitely");
    }

    #[test]
    fn previews_match_only_rows_the_menu_lists() {
        // Thursday is tomorrow, so its first row ties with Tomorrow and the
        // second is the same time again, not a duplicate of a listed row.
        let presets = [
            on(PresetDay::Tomorrow, "09:00"),
            on(PresetDay::Thursday, "09:00"),
            on(PresetDay::Thursday, "09:00"),
        ];
        let previews = previews(&presets, &at("2026-12-09T10:00", RIGA));
        assert_eq!(previews[1..], [RowPreview::SameTime, RowPreview::SameTime]);
    }

    #[test]
    fn menu_summary_tells_repeated_labels_apart() {
        let presets = [
            on(PresetDay::Tomorrow, "09:00"),
            on(PresetDay::Tomorrow, "14:00"),
            after(60),
        ];
        assert_eq!(
            menu_summary(&presets, &at("2026-12-09T10:00", RIGA)),
            "In 1 hour · Tomorrow 09:00 · Tomorrow 14:00 · Indefinitely"
        );
    }

    #[test]
    fn sort_rows_puts_passed_rows_last_and_keeps_keys_with_their_rows() {
        let mut rows = vec![
            ('a', on(PresetDay::Today, "09:00")),
            ('b', on(PresetDay::Tomorrow, "09:00")),
            ('c', after(60)),
        ];
        sort_rows(&mut rows, &at("2026-12-09T10:00", RIGA));
        let keys = rows.iter().map(|(key, _)| *key).collect::<Vec<_>>();
        assert_eq!(keys, ['c', 'b', 'a']);
    }

    #[test]
    fn same_presets_ignores_order() {
        let mut shuffled = DEFAULT_PRESETS;
        shuffled.reverse();
        assert!(same_presets(&shuffled, &DEFAULT_PRESETS));
        assert!(!same_presets(&shuffled[1..], &DEFAULT_PRESETS));
    }

    #[test]
    fn next_candidate_skips_listed_presets() {
        assert_eq!(next_candidate(&DEFAULT_PRESETS), after(30));
        assert_eq!(next_candidate(&[]), DEFAULT_PRESETS[0]);
        assert_eq!(next_candidate(&ADD_CANDIDATES), after(60));
    }

    #[rstest]
    #[case::later_today("2026-12-09T16:00:00Z", "Snoozed until 18:00")]
    #[case::this_week("2026-12-14T07:00:00Z", "Snoozed until Mon 09:00")]
    #[case::further("2026-12-24T07:00:00Z", "Snoozed until Dec 24 09:00")]
    #[case::indefinitely("9999-12-30T00:00:00Z", "Snoozed indefinitely")]
    fn snoozed_text_says_until_when(#[case] until: &str, #[case] expected: &str) {
        let now = at("2026-12-09T10:00", RIGA);
        assert_eq!(snoozed_text(ts(until), &now), expected);
    }
}
