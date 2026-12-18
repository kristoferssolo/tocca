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

mod editor;
mod resolve;
#[cfg(test)]
mod tests;

pub use crate::ui::snooze::presets::{
    editor::{RowPreview, menu_summary, next_candidate, previews, same_presets, sort_rows},
    resolve::{pick, reminder_text, resolve, resolve_all, resolve_custom, snoozed_text},
};
use jiff::{
    Timestamp,
    civil::{Time, Weekday},
};
use serde::{Deserialize, Serialize};
use std::fmt;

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

/// What the custom snooze dialog asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomSnooze<'a> {
    /// A local date as `YYYY-MM-DD` and time as `HH:MM`, as date and time
    /// inputs give them
    Date { date: &'a str, time: &'a str },
    /// A positive amount of `unit`, possibly fractional
    Duration { amount: &'a str, unit: DurationUnit },
}
