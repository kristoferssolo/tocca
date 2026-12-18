//! Helpers for the Snooze options editor in Settings: row previews, menu
//! summaries, sorting, equivalence checks, and suggested candidates.

use crate::ui::snooze::presets::{
    DEFAULT_PRESETS, PresetDay, SnoozePreset, TimeOfDay,
    resolve::{resolve, resolve_all, wake_minute},
};
use jiff::ZonedDateTime;
use std::collections::HashSet;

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
    let mut seen_presets = HashSet::new();
    let mut seen_wakes = HashSet::new();
    presets
        .iter()
        .map(|&preset| {
            let Some(option) = resolve(preset, now) else {
                return RowPreview::Passed;
            };
            if seen_presets.contains(&preset) {
                return RowPreview::Duplicate;
            }
            let wake = wake_minute(option.until);
            if seen_wakes.contains(&wake) {
                return RowPreview::SameTime;
            }
            seen_presets.insert(preset);
            seen_wakes.insert(wake);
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

const fn preset_sort_key(preset: SnoozePreset) -> (u8, u32, i8, i8) {
    match preset {
        SnoozePreset::After { minutes } => (0, minutes, 0, 0),
        SnoozePreset::At { day, time } => {
            let day = match day {
                PresetDay::Today => 0,
                PresetDay::Tomorrow => 1,
                PresetDay::Monday => 2,
                PresetDay::Tuesday => 3,
                PresetDay::Wednesday => 4,
                PresetDay::Thursday => 5,
                PresetDay::Friday => 6,
                PresetDay::Saturday => 7,
                PresetDay::Sunday => 8,
            };
            (1, day, time.hour, time.minute)
        }
    }
}

/// Whether two lists offer the same presets. Order is only display order.
#[must_use]
pub fn same_presets(left: &[SnoozePreset], right: &[SnoozePreset]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let keys = |presets: &[SnoozePreset]| {
        let mut keys = presets
            .iter()
            .copied()
            .map(preset_sort_key)
            .collect::<Vec<_>>();
        keys.sort_unstable();
        keys
    };
    keys(left) == keys(right)
}

/// The preset an added row starts as: the first suggestion not yet listed.
#[must_use]
pub fn next_candidate(presets: &[SnoozePreset]) -> SnoozePreset {
    ADD_CANDIDATES
        .into_iter()
        .find(|candidate| !presets.contains(candidate))
        .unwrap_or(SnoozePreset::After { minutes: 60 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::snooze::presets::tests::{RIGA, after, at, on};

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
}
