use super::*;
use crate::ui::snooze::presets::resolve::resolve;
use claims::{assert_ok, assert_some, assert_some_eq};
use jiff::{ZonedDateTime, tz::TimeZone};
use rstest::rstest;

pub(super) const RIGA: &str = "Europe/Riga";
const NEW_YORK: &str = "America/New_York";

/// `local` in `zone`, as the clock the menu reads
pub(super) fn at(local: &str, zone: &str) -> ZonedDateTime {
    let zone = assert_ok!(TimeZone::get(zone));
    let local: jiff::civil::DateTime = assert_ok!(local.parse());
    assert_ok!(local.to_zoned_datetime(zone))
}

fn ts(text: &str) -> Timestamp {
    assert_ok!(text.parse())
}

pub(super) fn after(minutes: u32) -> SnoozePreset {
    SnoozePreset::After { minutes }
}

pub(super) fn on(day: PresetDay, time: &str) -> SnoozePreset {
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
    "2027-03-28T06:00:00Z",
    "09:00"
)]
#[case::tomorrow_across_fall_back(
    "2026-10-24T23:30",
    on(PresetDay::Tomorrow, "09:00"),
    "2026-10-25T07:00:00Z",
    "09:00"
)]
// 03:30 does not exist that day; the clock already reads 04:30 then.
#[case::skipped_time(
    "2027-03-28T00:30",
    on(PresetDay::Today, "03:30"),
    "2027-03-28T01:30:00Z",
    "04:30"
)]
// 03:30 happens twice; the first one, still in summer time, wins.
#[case::repeated_time(
    "2026-10-25T00:30",
    on(PresetDay::Today, "03:30"),
    "2026-10-25T00:30:00Z",
    "03:30"
)]
// Durations are elapsed time, whatever the clock does.
#[case::duration_across_spring_forward(
    "2027-03-28T01:30",
    after(180),
    "2027-03-28T02:30:00Z",
    "05:30"
)]
fn set_times_keep_their_local_time_across_daylight_saving(
    #[case] now: &str,
    #[case] preset: SnoozePreset,
    #[case] expected: &str,
    #[case] when: &str,
) {
    let option = assert_some!(resolve(preset, &at(now, RIGA)));
    assert_eq!(option.until, ts(expected));
    assert_eq!(option.when, when);
}

#[rstest]
#[case::duration_starts_at_pick(
    "2026-12-09T10:00",
    "2026-12-09T10:05",
    "after:60",
    Some("2026-12-09T09:05:00Z")
)]
// Drawn before midnight, picked after: still the Thursday morning shown.
#[case::set_time_keeps_shown_wake(
    "2026-12-09T23:59",
    "2026-12-10T00:01",
    "at:tomorrow:09:00",
    Some("2026-12-10T07:00:00Z")
)]
#[case::passed_set_time_gives_nothing(
    "2026-12-09T17:59",
    "2026-12-09T18:01",
    "at:today:18:00",
    None
)]
fn pick_resolves_durations_fresh_and_keeps_live_set_times(
    #[case] drawn_at: &str,
    #[case] picked_at: &str,
    #[case] id: &str,
    #[case] expected: Option<&str>,
) {
    let shown = resolve_all(&DEFAULT_PRESETS, &at(drawn_at, RIGA));
    let picked = pick(&shown, id, &DEFAULT_PRESETS, &at(picked_at, RIGA));
    assert_eq!(picked.map(|option| option.until), expected.map(ts));
}

#[rstest]
#[case::date("2026-09-14", "15:00", Some("2026-09-14T19:00:00Z"))]
#[case::now_is_not_future("2026-09-14", "14:30", None)]
#[case::rolled_over_date("2026-02-30", "09:00", None)]
#[case::loose_date("2026-9-14", "15:00", None)]
#[case::loose_time("2026-09-14", "3:00", None)]
#[case::out_of_range_time("2026-09-14", "24:00", None)]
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
#[case::not_a_number("two", DurationUnit::Hours, None)]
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
    claims::assert_err!(serde_json::from_str::<Vec<SnoozePreset>>(
        r#"[{"kind":"at","day":"monday","time":"9:00"}]"#
    ));
}

#[test]
fn sanitize_drops_out_of_range_durations_and_extra_rows() {
    let mut stored = vec![after(0), after(MAX_PRESET_MINUTES + 1)];
    stored.extend((1..=10).map(after));
    let kept = sanitize(stored);
    assert_eq!(kept.len(), MAX_PRESETS);
    assert_some_eq!(kept.first(), &after(1));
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
