//! What the standup draft covers: one line that opens its editor.

use crate::{
    api::{LoadedDays, StandupPeriod, StandupPlan, StandupStart},
    ui::AppState,
};
use dioxus::prelude::*;
use jiff::{
    SignedDuration, Timestamp,
    civil::{Date, Time},
    tz::TimeZone,
};
use std::iter;

/// The period of the next draft, and its editor once opened
#[component]
pub fn StandupPeriodLine() -> Element {
    let standup = use_context::<AppState>().standup;
    let mut editing = use_signal(|| false);
    let plan = standup.plan.read();
    let (Some(plan), Some(period)) = (&*plan, standup.period()) else {
        return rsx! {};
    };
    let zone = zone(plan);
    let now = Timestamp::now();
    let today = now.to_zoned_datetime(zone.clone()).date();
    let missing = missing_work(&plan.loaded, period.from, now);
    rsx! {
        div { class: "flex flex-wrap items-center gap-1 text-xs text-muted",
            span { "{moment(period.from, today, &zone)} to {moment(period.to, today, &zone)}" }
            button {
                r#type: "button",
                class: "btn-text",
                aria_label: if editing() { "Close the period editor" } else { "Change the period" },
                aria_expanded: editing(),
                onclick: move |_| editing.toggle(),
                if editing() {
                    "Done"
                } else {
                    "Change"
                }
            }
        }
        if editing() {
            div { class: "flex flex-col gap-2 pt-2",
                div {
                    class: "flex flex-wrap gap-1",
                    role: "group",
                    aria_label: "Report from an earlier standup",
                    for (start, label) in labelled(&plan.starts, today, &zone) {
                        button {
                            key: "{start.meeting_at}",
                            r#type: "button",
                            class: "btn btn-small",
                            class: if start.from == period.from { "bg-control-hover" } else { "text-muted" },
                            aria_pressed: start.from == period.from,
                            onclick: move |_| {
                                standup
                                    .choose(StandupPeriod {
                                        from: start.from,
                                        ..period
                                    });
                                standup.show_in_fields();
                            },
                            "{label}"
                        }
                    }
                }
                for change in iter::once(*standup.period_changes.read()) {
                    PeriodFields { key: "{change}", period, zone: zone.clone() }
                }
            }
        }
        if let Some(problem) = *standup.period_problem.read() {
            p { class: "settings-error pt-1", role: "alert", "{problem}" }
        } else if let Some(missing) = missing {
            p { class: "pt-1 text-xs text-slack", "{missing}" }
        }
    }
}

/// The start and end as dates and times. They take the period only when they
/// mount, as writing a keystroke back can reset a half-typed date.
#[component]
fn PeriodFields(period: StandupPeriod, zone: TimeZone) -> Element {
    let mut standup = use_context::<AppState>().standup;
    let from = use_moment_fields(period.from, &zone);
    let to = use_moment_fields(period.to, &zone);
    let changed = use_callback(
        move |()| match (from.timestamp(&zone), to.timestamp(&zone)) {
            (Some(from), Some(to)) => standup.choose(StandupPeriod { from, to }),
            _ => standup
                .period_problem
                .set(Some("Enter a date and a time for both.")),
        },
    );
    rsx! {
        div { class: "flex flex-wrap items-center gap-x-3.5 gap-y-1.5 text-xs text-muted",
            MomentInputs { name: "From", fields: from, changed }
            MomentInputs { name: "To", fields: to, changed }
        }
    }
}

/// A date and a time as typed
#[derive(Clone, Copy, PartialEq)]
struct MomentFields {
    date: Signal<String>,
    time: Signal<String>,
}

impl MomentFields {
    /// The time meant in `zone`, or `None` while part of it is missing
    fn timestamp(self, zone: &TimeZone) -> Option<Timestamp> {
        parse_moment(&self.date.peek(), &self.time.peek(), zone)
    }
}

fn use_moment_fields(at: Timestamp, zone: &TimeZone) -> MomentFields {
    let local = at.to_zoned_datetime(zone.clone());
    MomentFields {
        date: use_signal(|| local.date().to_string()),
        time: use_signal(|| local.strftime("%H:%M").to_string()),
    }
}

#[component]
fn MomentInputs(name: &'static str, fields: MomentFields, changed: Callback<()>) -> Element {
    let MomentFields { mut date, mut time } = fields;
    let initial = use_hook(|| (date.peek().clone(), time.peek().clone()));
    rsx! {
        div { class: "flex items-center gap-1.5",
            "{name}"
            input {
                class: "dialog-input",
                r#type: "date",
                aria_label: "{name} date",
                initial_value: "{initial.0}",
                oninput: move |event| {
                    date.set(event.value());
                    changed(());
                },
            }
            input {
                class: "dialog-input",
                r#type: "time",
                aria_label: "{name} time",
                initial_value: "{initial.1}",
                oninput: move |event| {
                    time.set(event.value());
                    changed(());
                },
            }
        }
    }
}

/// The time zone the standup schedule is in. A client without its rules
/// falls back to the system's.
fn zone(plan: &StandupPlan) -> TimeZone {
    TimeZone::get(&plan.time_zone).unwrap_or_else(|_| TimeZone::system())
}

/// A time skipped by a daylight saving change moves forward by the gap, and
/// a repeated one uses its first occurrence, as scheduled meetings do.
fn parse_moment(date: &str, time: &str, zone: &TimeZone) -> Option<Timestamp> {
    let date = date.parse::<Date>().ok()?;
    let time = time.parse::<Time>().ok()?;
    zone.to_ambiguous_timestamp(date.to_datetime(time))
        .compatible()
        .ok()
}

/// `today, 10:00` or `Thu 17 Dec, 10:00`, with the year when it is another one
fn moment(at: Timestamp, today: Date, zone: &TimeZone) -> String {
    let local = at.to_zoned_datetime(zone.clone());
    format!("{}, {}", day(local.date(), today), local.strftime("%H:%M"))
}

fn day(date: Date, today: Date) -> String {
    if date == today {
        return "today".to_owned();
    }
    let format = if date.year() == today.year() {
        "%a %-d %b"
    } else {
        "%a %-d %b %Y"
    };
    date.strftime(format).to_string()
}

/// Each start with its day and whether a standup was held then
fn labelled(starts: &[StandupStart], today: Date, zone: &TimeZone) -> Vec<(StandupStart, String)> {
    let last_held = starts.iter().find(|start| start.held);
    starts
        .iter()
        .map(|start| {
            let day = day(
                start.meeting_at.to_zoned_datetime(zone.clone()).date(),
                today,
            );
            let label = if Some(start) == last_held {
                format!("{day}, last held")
            } else if start.held {
                format!("{day}, held")
            } else {
                day
            };
            (*start, label)
        })
        .collect()
}

/// Which sources do not reach back to `from`, if any
fn missing_work(loaded: &[LoadedDays], from: Timestamp, now: Timestamp) -> Option<String> {
    let age = now.duration_since(from);
    let short = loaded
        .iter()
        .filter(|loaded| {
            let hours = i64::from(loaded.days).saturating_mul(24);
            age > SignedDuration::from_hours(hours)
        })
        .map(|loaded| format!("{} days from {}", loaded.days, loaded.source))
        .collect::<Vec<_>>();
    (!short.is_empty()).then(|| {
        format!(
            "Older work may be missing. tocca loads {}.",
            short.join(", ")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_ok, assert_some_eq};
    use rstest::rstest;

    fn at(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    fn riga() -> TimeZone {
        assert_ok!(TimeZone::get("Europe/Riga"))
    }

    #[rstest]
    #[case::today("2026-12-24T08:00:00Z", "today, 10:00")]
    #[case::this_year("2026-12-17T08:00:00Z", "Thu 17 Dec, 10:00")]
    #[case::next_year("2027-01-04T08:00:00Z", "Mon 4 Jan 2027, 10:00")]
    fn moments_read_in_the_zone_of_the_schedule(#[case] text: &str, #[case] expected: &str) {
        let today = assert_ok!("2026-12-24".parse());
        assert_eq!(moment(at(text), today, &riga()), expected);
    }

    #[rstest]
    #[case::complete("2026-12-17", "10:00", Some("2026-12-17T08:00:00Z"))]
    #[case::no_date("", "10:00", None)]
    #[case::no_time("2026-12-17", "", None)]
    #[case::skipped_by_a_clock_change("2026-03-29", "03:30", Some("2026-03-29T01:30:00Z"))]
    fn typed_moments_need_a_date_and_a_time(
        #[case] date: &str,
        #[case] time: &str,
        #[case] expected: Option<&str>,
    ) {
        assert_eq!(parse_moment(date, time, &riga()), expected.map(at));
    }

    #[test]
    fn warns_only_about_sources_that_do_not_reach_back() {
        let loaded = [("Jira", 14), ("Slack", 7)].map(|(source, days)| LoadedDays {
            source: source.to_owned(),
            days,
        });
        let now = at("2026-12-24T08:00:00Z");
        assert_eq!(missing_work(&loaded, at("2026-12-17T08:00:00Z"), now), None);
        assert_some_eq!(
            missing_work(&loaded, at("2026-12-14T08:00:00Z"), now),
            "Older work may be missing. tocca loads 7 days from Slack."
        );
        assert_some_eq!(
            missing_work(&loaded, at("2026-12-07T08:00:00Z"), now),
            "Older work may be missing. tocca loads 14 days from Jira, 7 days from Slack."
        );
    }
}
