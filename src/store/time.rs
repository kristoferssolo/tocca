use jiff::Timestamp;
use jiff::fmt::temporal::DateTimePrinter;

use crate::store::{Result, StoreError};

/// Fixed-width UTC RFC 3339 printer with nanosecond precision so stored text
/// round-trips losslessly and orders chronologically under `SQLite` `TEXT`
/// comparisons.
const TIMESTAMP_PRINTER: DateTimePrinter = DateTimePrinter::new().precision(Some(9));

pub fn format_timestamp(timestamp: Timestamp) -> String {
    TIMESTAMP_PRINTER.timestamp_to_string(&timestamp)
}

pub fn parse_timestamp(field: &'static str, raw: &str) -> Result<Timestamp> {
    raw.parse::<Timestamp>()
        .map_err(|source| StoreError::InvalidTimestamp {
            field,
            raw: raw.to_owned(),
            source,
        })
}

#[cfg(test)]
mod tests {
    use claims::{assert_err, assert_ok, assert_ok_eq};
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::whole_second("2026-04-08T12:34:56Z")]
    #[case::subsecond_nanos("2026-04-08T12:34:56.000000001Z")]
    #[case::unix_epoch("1970-01-01T00:00:00Z")]
    fn round_trips_timestamps_losslessly(#[case] input: &str) {
        let timestamp: Timestamp = assert_ok!(input.parse());
        let formatted = format_timestamp(timestamp);
        assert_ok_eq!(parse_timestamp("test", &formatted), timestamp);
    }

    #[test]
    fn formatted_timestamps_preserve_chronological_text_order() {
        let whole: Timestamp = assert_ok!("2026-04-08T12:34:56Z".parse());
        let fractional: Timestamp = assert_ok!("2026-04-08T12:34:56.5Z".parse());
        assert!(format_timestamp(whole) < format_timestamp(fractional));
    }

    #[rstest]
    #[case::empty("")]
    #[case::garbage("not-a-timestamp")]
    fn rejects_invalid_stored_timestamps(#[case] raw: &str) {
        assert_err!(parse_timestamp("created_at", raw));
    }
}
