//! The Snooze section of Settings: edits the snooze menu's presets.

use crate::ui::{
    AppState,
    icons::{Glyph, Icon},
    snooze::{
        local_now,
        presets::{
            self, DEFAULT_PRESETS, DurationUnit, MAX_PRESET_MINUTES, MAX_PRESETS, PresetDay,
            RowPreview, SnoozePreset, TimeOfDay,
        },
    },
};
use dioxus::prelude::*;
use std::iter;
use strum::IntoEnumIterator;

/// The Snooze section of Settings: edits the snooze menu's presets, and
/// every change saves at once, apart from config.toml. Rows sort like the
/// menu when the section opens and then stay put, so a row never moves under
/// the pointer. Each row keeps a key, so its field state stays with it when
/// another row goes.
#[component]
pub fn SnoozeOptions() -> Element {
    let app = use_context::<AppState>();
    let mut rows = use_signal(|| {
        let mut rows = app
            .snooze_presets
            .peek()
            .iter()
            .copied()
            .enumerate()
            .collect::<Vec<_>>();
        presets::sort_rows(&mut rows, &local_now());
        rows
    });
    let mut next_key = use_signal(|| rows.peek().len());
    // The presets load from the webview after the app starts, perhaps after
    // this section first renders on first run, so the rows follow them.
    use_effect(move || {
        let stored = app.snooze_presets.read().clone();
        let shown = rows
            .peek()
            .iter()
            .map(|&(_, preset)| preset)
            .collect::<Vec<_>>();
        if presets::same_presets(&shown, &stored) {
            return;
        }
        let first = *next_key.peek();
        next_key.set(first.saturating_add(stored.len()));
        let mut fresh = stored
            .into_iter()
            .enumerate()
            .map(|(index, preset)| (first.saturating_add(index), preset))
            .collect::<Vec<_>>();
        presets::sort_rows(&mut fresh, &local_now());
        rows.set(fresh);
    });
    let mut fresh_key = move || {
        let key = next_key();
        next_key.set(key.saturating_add(1));
        key
    };
    let mut save = move |next: Vec<(usize, SnoozePreset)>| {
        app.set_snooze_presets(next.iter().map(|&(_, preset)| preset).collect());
        rows.set(next);
    };
    let now = local_now();
    let shown = rows();
    let list = shown.iter().map(|&(_, preset)| preset).collect::<Vec<_>>();
    let previews = presets::previews(&list, &now);
    let summary = presets::menu_summary(&list, &now);
    let full = list.len() >= MAX_PRESETS;
    let changed = !presets::same_presets(&list, &DEFAULT_PRESETS);
    rsx! {
        section { class: "pb-4", aria_label: "Snooze options",
            ul { class: "snooze-rows px-1",
                for (index, (key, preset)) in shown.iter().copied().enumerate() {
                    PresetRow {
                        key: "{key}",
                        number: index.saturating_add(1),
                        preset,
                        preview: previews.get(index).cloned().unwrap_or(RowPreview::Passed),
                        onchange: move |next: SnoozePreset| {
                            let mut edited = rows();
                            if let Some(row) = edited.get_mut(index) {
                                row.1 = next;
                            }
                            save(edited);
                        },
                        onremove: move |()| {
                            let mut edited = rows();
                            if index < edited.len() {
                                edited.remove(index);
                            }
                            save(edited);
                        },
                    }
                }
            }
            p { class: "px-1 pt-1 text-xs text-muted", "Menu now: {summary}" }
            div { class: "flex items-center gap-2 px-1 pt-1 text-xs text-muted",
                button {
                    r#type: "button",
                    class: "btn-text",
                    disabled: full,
                    onclick: move |_| {
                        let mut edited = rows();
                        let presets = edited
                            .iter()
                            .map(|&(_, preset)| preset)
                            .collect::<Vec<_>>();
                        edited.push((fresh_key(), presets::next_candidate(&presets)));
                        save(edited);
                    },
                    Icon { glyph: Glyph::Plus }
                    "Add option"
                }
                if full {
                    span { "Up to {MAX_PRESETS} options" }
                }
                if changed {
                    button {
                        r#type: "button",
                        class: "btn btn-small ml-auto",
                        onclick: move |_| {
                            let mut defaults = DEFAULT_PRESETS
                                .into_iter()
                                .map(|preset| (fresh_key(), preset))
                                .collect::<Vec<_>>();
                            presets::sort_rows(&mut defaults, &local_now());
                            save(defaults);
                        },
                        "Reset"
                    }
                }
            }
        }
    }
}

/// One preset's fields: when it wakes, then a duration or a time, its
/// preview as the menu lists it, and Remove.
#[component]
fn PresetRow(
    number: usize,
    preset: SnoozePreset,
    preview: RowPreview,
    onchange: EventHandler<SnoozePreset>,
    onremove: EventHandler<()>,
) -> Element {
    // Switching between a duration and a set time keeps the other kind's
    // last value, so a misclick on When can be undone without retyping it.
    let mut memory = use_signal(|| (60_u32, TimeOfDay::default()));
    rsx! {
        li {
            class: "snooze-row",
            role: "group",
            aria_label: "Snooze option {number}",
            select {
                class: "link-select",
                aria_label: "When",
                onchange: move |event| {
                    let (minutes, time) = memory();
                    let next = match (preset, event.value().parse::<PresetDay>().ok()) {
                        (SnoozePreset::After { .. }, None) => return,
                        (SnoozePreset::At { time, .. }, None) => {
                            memory.set((minutes, time));
                            SnoozePreset::After { minutes }
                        }
                        (SnoozePreset::After { minutes }, Some(day)) => {
                            memory.set((minutes, time));
                            SnoozePreset::At { day, time }
                        }
                        (SnoozePreset::At { time, .. }, Some(day)) => SnoozePreset::At { day, time },
                    };
                    onchange.call(next);
                },
                option {
                    value: "after",
                    selected: matches!(preset, SnoozePreset::After { .. }),
                    "In"
                }
                for day in PresetDay::iter() {
                    option {
                        value: "{day}",
                        selected: matches!(preset, SnoozePreset::At { day: at, .. } if at == day),
                        {day.label()}
                    }
                }
            }
            match preset {
                SnoozePreset::After { minutes } => rsx! {
                    DurationFields {
                        minutes,
                        onchange: move |minutes| onchange.call(SnoozePreset::After { minutes }),
                    }
                },
                SnoozePreset::At { day, time } => rsx! {
                    span { class: "text-xs text-muted", "at" }
                    input {
                        class: "link-select",
                        r#type: "time",
                        aria_label: "Time",
                        value: "{time}",
                        onchange: move |event| {
                            if let Some(time) = TimeOfDay::parse(&event.value()) {
                                onchange.call(SnoozePreset::At { day, time });
                            }
                        },
                    }
                },
            }
            span { class: "snooze-preview",
                match &preview {
                    RowPreview::Menu { label, when } => rsx! {
                        span { class: "text-text", "{label}" }
                        span { class: "ps-2 tabular-nums", "{when}" }
                    },
                    other => rsx! {
                        {other.note().unwrap_or_default()}
                    },
                }
            }
            button {
                r#type: "button",
                class: "btn-icon",
                aria_label: "Remove snooze option {number}",
                onclick: move |_| onremove.call(()),
                Icon { glyph: Glyph::X }
            }
        }
    }
}

/// A duration's amount and unit. The amount saves when the field commits
/// (blur, Enter, or a step), so half-typed values never save, and an
/// unreadable one puts the saved amount back.
#[component]
fn DurationFields(minutes: u32, onchange: EventHandler<u32>) -> Element {
    // The chosen unit stays while stepping, so 59 → 60 minutes does not jump to hours.
    let mut chosen = use_signal(|| presets::split_minutes(minutes).1);
    let mut resets = use_signal(|| 0_u32);
    let unit = if minutes.is_multiple_of(chosen().minutes()) {
        chosen()
    } else {
        presets::split_minutes(minutes).1
    };
    let amount = minutes.checked_div(unit.minutes()).unwrap_or_default();
    let max_amount = MAX_PRESET_MINUTES
        .checked_div(unit.minutes())
        .unwrap_or_default();
    // Keyed by unit and resets only: a commit leaves the typed amount in
    // place, so the field keeps focus while stepping.
    let field = format!("{}-{}", unit.name(2), resets());
    rsx! {
        for key in iter::once(field) {
            input {
                key: "{key}",
                class: "link-select w-16",
                r#type: "number",
                aria_label: "Amount",
                min: "1",
                max: "{max_amount}",
                step: "1",
                initial_value: "{amount}",
                onchange: move |event| {
                    let typed = event.value().trim().parse::<u32>().ok();
                    let next = typed.map(|typed| typed.clamp(1, max_amount));
                    if let Some(next) = next
                        && next != amount
                    {
                        onchange.call(next.saturating_mul(unit.minutes()));
                    }
                    // An unreadable or out-of-range entry shows what was saved.
                    if next.is_none() || next != typed {
                        resets.set(resets().wrapping_add(1));
                    }
                },
            }
        }
        select {
            class: "link-select",
            aria_label: "Unit",
            onchange: move |event| {
                if let Some(next) = DurationUnit::from_key(&event.value()) {
                    chosen.set(next);
                    onchange.call(amount.saturating_mul(next.minutes()).min(MAX_PRESET_MINUTES));
                }
            },
            for choice in DurationUnit::ALL {
                option { value: choice.name(2), selected: unit == choice, {choice.name(amount)} }
            }
        }
    }
}
