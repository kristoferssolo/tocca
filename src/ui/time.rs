//! Short time labels for work items and messages, and the snooze deadline.

use jiff::{SignedDuration, Timestamp, tz::TimeZone};

/// Short age such as `5m`, `6h`, or `3d`. Future times read as `now`.
#[must_use]
pub fn age(at: Timestamp, now: Timestamp) -> String {
    let elapsed = now.duration_since(at).max(SignedDuration::ZERO);
    let hours = elapsed.as_hours();
    if hours < 1 {
        return format!("{}m", elapsed.as_mins());
    }
    if hours < 24 {
        return format!("{hours}h");
    }
    format!("{}d", hours.checked_div(24).unwrap_or_default())
}

/// A day within the coming or past week as its weekday (`Mon`), with the time
/// when `with_time` is set; anything further away as `Dec 3`.
#[must_use]
pub fn day(at: Timestamp, now: Timestamp, zone: &TimeZone, with_time: bool) -> String {
    let local = at.to_zoned_datetime(zone.clone());
    let days_away = now.duration_since(at).abs().as_hours().checked_div(24);
    let format = match (days_away, with_time) {
        (Some(0..7), true) => "%a %H:%M",
        (Some(0..7), false) => "%a",
        _ => "%b %-d",
    };
    local.strftime(format).to_string()
}

/// Snoozing hides a thread until 09:00 on the next day in `zone`.
///
/// # Errors
///
/// Fails only when the next morning is outside the supported time range.
pub fn snooze_until(now: Timestamp, zone: &TimeZone) -> Result<Timestamp, jiff::Error> {
    let morning = now
        .to_zoned_datetime(zone.clone())
        .tomorrow()?
        .with()
        .hour(9)
        .minute(0)
        .second(0)
        .subsec_nanosecond(0)
        .build()?;
    Ok(morning.timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_ok, assert_ok_eq};
    use jiff::tz::offset;
    use rstest::rstest;

    fn ts(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    #[rstest]
    #[case::just_now("2026-12-10T11:59:30Z", "0m")]
    #[case::minutes("2026-12-10T11:15:00Z", "45m")]
    #[case::hours("2026-12-10T06:00:00Z", "6h")]
    #[case::days("2026-12-07T11:00:00Z", "3d")]
    #[case::future("2026-12-10T13:00:00Z", "0m")]
    fn age_uses_the_largest_whole_unit(#[case] at: &str, #[case] expected: &str) {
        assert_eq!(age(ts(at), ts("2026-12-10T12:00:00Z")), expected);
    }

    #[rstest]
    #[case::this_week("2026-12-14T09:00:00Z", true, "Mon 09:00")]
    #[case::past_weekday("2026-12-08T17:30:00Z", false, "Tue")]
    #[case::far_away("2026-11-20T09:00:00Z", true, "Nov 20")]
    fn day_names_the_weekday_within_a_week(
        #[case] at: &str,
        #[case] with_time: bool,
        #[case] expected: &str,
    ) {
        let now = ts("2026-12-10T12:00:00Z");
        assert_eq!(day(ts(at), now, &TimeZone::UTC, with_time), expected);
    }

    #[test]
    fn snooze_lasts_until_the_next_local_morning() {
        // 00:30 on Dec 11 in UTC+2, so the next morning is Dec 12
        let zone = TimeZone::fixed(offset(2));
        let until = snooze_until(ts("2026-12-10T22:30:00Z"), &zone);
        assert_ok_eq!(until, ts("2026-12-12T07:00:00Z"));
    }
}
