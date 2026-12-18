//! Resolving snooze presets and custom inputs against a clock, and formatting
//! wake times for Undo toasts.

use crate::ui::snooze::presets::{
    CustomSnooze, INDEFINITE_UNTIL, PresetDay, SnoozeOption, SnoozePreset, TimeOfDay, indefinite,
    is_indefinite, split_minutes,
};
use jiff::{SignedDuration, Span, Timestamp, ZonedDateTime, civil::Date, tz::AmbiguousOffset};
use std::collections::HashSet;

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
pub(super) fn wake_minute(until: Timestamp) -> i64 {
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
