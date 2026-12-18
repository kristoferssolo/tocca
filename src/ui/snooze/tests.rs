use super::*;
use crate::{api::Inbox, ui::use_app_state};
use dioxus::core::NoOpMutations;
use jiff::SignedDuration;
use std::{cell::RefCell, rc::Rc, sync::Arc};

/// Renders `view` with app state that the test can change between renders
#[derive(Clone)]
struct HarnessProps {
    view: fn() -> Element,
    handle: Rc<RefCell<Option<AppState>>>,
}

impl PartialEq for HarnessProps {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.handle, &other.handle)
    }
}

#[allow(non_snake_case)]
fn Harness(props: HarnessProps) -> Element {
    let HarnessProps { view, handle } = props;
    let state = use_app_state(Inbox {
        revision: 1,
        threads: Arc::from(Vec::new()),
        sources: Vec::new(),
        setup: Vec::new(),
        needs_config: false,
        fixtures: false,
        mention_names: Vec::new(),
        generation: 0,
    });
    *handle.borrow_mut() = Some(state);
    view()
}

struct Screen {
    vdom: VirtualDom,
    state: AppState,
}

impl Screen {
    fn new(view: fn() -> Element) -> Self {
        let handle = Rc::new(RefCell::new(None));
        let mut vdom = VirtualDom::new_with_props(
            Harness,
            HarnessProps {
                view,
                handle: Rc::clone(&handle),
            },
        );
        vdom.rebuild_in_place();
        let state = handle.borrow().expect("state initialized");
        Self { vdom, state }
    }

    /// Changes the state, then renders as the webview would show it
    fn after(&mut self, change: impl FnOnce(AppState)) -> String {
        let state = self.state;
        self.vdom.in_runtime(|| change(state));
        self.vdom.render_immediate(&mut NoOpMutations);
        dioxus::ssr::render(&self.vdom)
    }
}

fn row_menu() -> Element {
    rsx! {
        SnoozeMenu {
            id: ThreadId::from_stored("ticket:OPS-1".to_owned()),
            menu_id: "menu".to_owned(),
            labelled: false,
        }
    }
}

fn remind_menu() -> Element {
    rsx! {
        SnoozeMenu {
            id: ThreadId::from_stored("ticket:OPS-1".to_owned()),
            menu_id: "menu".to_owned(),
            labelled: true,
            kind: MenuKind::Remind,
        }
    }
}

fn remind_menu_with_reminder() -> Element {
    rsx! {
        SnoozeMenu {
            id: ThreadId::from_stored("ticket:OPS-1".to_owned()),
            menu_id: "menu".to_owned(),
            labelled: true,
            kind: MenuKind::Remind,
            reminder: Timestamp::now(),
        }
    }
}

#[rstest::rstest]
#[case::without_a_reminder(remind_menu, &["In 1 hour", "In 3 hours", "Custom…"])]
#[case::with_a_reminder(remind_menu_with_reminder, &["In 1 hour", "In 3 hours", "No reminder", "Custom…"])]
fn the_remind_menu_offers_presets_and_clears_only_a_set_reminder(
    #[case] view: fn() -> Element,
    #[case] rows: &[&str],
) {
    let mut screen = Screen::new(view);
    let closed = screen.after(durations);
    assert!(closed.contains(">Remind<"), "{closed}");
    let open = screen.after(|mut state| state.snooze_menu.set(Some("menu".to_owned())));
    assert!(!open.contains("Indefinitely"), "{open}");
    assert_eq!(
        open.contains("No reminder"),
        rows.contains(&"No reminder"),
        "{open}"
    );
    let positions = rows
        .iter()
        .map(|row| open.find(row).unwrap_or_else(|| panic!("{row} in {open}")))
        .collect::<Vec<_>>();
    assert!(positions.is_sorted(), "{open}");
    let last = rows.len().saturating_sub(1);
    assert!(open.contains(&format!(r#"id="menu-{last}""#)), "{open}");
}

fn durations(mut state: AppState) {
    state.snooze_presets.set(vec![
        SnoozePreset::After { minutes: 180 },
        SnoozePreset::After { minutes: 60 },
    ]);
}

#[test]
fn the_menu_opens_with_presets_soonest_first_then_custom() {
    let mut screen = Screen::new(row_menu);
    let closed = screen.after(durations);
    assert!(closed.contains("aria-expanded=false"), "{closed}");
    assert!(!closed.contains(r#"role="menu""#), "{closed}");

    let open = screen.after(|mut state| state.snooze_menu.set(Some("menu".to_owned())));
    assert!(open.contains("aria-expanded=true"), "{open}");
    let rows = ["In 1 hour", "In 3 hours", "Indefinitely", "Custom…"];
    let positions = rows
        .iter()
        .map(|row| open.find(row).unwrap_or_else(|| panic!("{row} in {open}")))
        .collect::<Vec<_>>();
    assert!(positions.is_sorted(), "{open}");
    // The first preset carries the id the button focuses on opening.
    let first = open.find(r#"id="menu-0""#).expect("first row");
    assert!(first < positions[0], "{open}");

    let other = screen.after(|mut state| state.snooze_menu.set(Some("other".to_owned())));
    assert!(!other.contains(r#"role="menu""#), "{other}");

    screen.after(|mut state| state.snooze_menu.set(Some("menu".to_owned())));
    let closed = screen.after(AppState::close_snooze_menu);
    assert!(!closed.contains(r#"role="menu""#), "{closed}");
}

/// The row menu, shown while Settings is closed, to stand in for a row
/// that leaves and comes back
fn leaving_row() -> Element {
    let state = use_context::<AppState>();
    if (state.settings.open)() {
        return rsx! {};
    }
    row_menu()
}

#[test]
fn a_menu_whose_row_leaves_stays_closed_when_the_row_returns() {
    let mut screen = Screen::new(leaving_row);
    let open = screen.after(|mut state| state.snooze_menu.set(Some("menu".to_owned())));
    assert!(open.contains(r#"role="menu""#), "{open}");
    screen.after(|mut state| state.settings.open.set(true));
    let back = screen.after(|mut state| state.settings.open.set(false));
    assert!(back.contains("aria-expanded=false"), "{back}");
    assert!(!back.contains(r#"role="menu""#), "{back}");
}

/// The editor, mounted while Settings is open, as the screen mounts it
fn editor() -> Element {
    let state = use_context::<AppState>();
    if !(state.settings.open)() {
        return rsx! {};
    }
    rsx! {
        SnoozeOptions {}
    }
}

#[test]
fn the_editor_offers_reset_only_for_changed_presets_and_stops_at_the_limit() {
    let mut screen = Screen::new(editor);
    let defaults = screen.after(|mut state| state.settings.open.set(true));
    assert!(defaults.contains("Snooze options"), "{defaults}");
    assert!(!defaults.contains(">Reset<"), "{defaults}");
    assert!(defaults.contains("Menu now: "), "{defaults}");
    assert!(!defaults.contains("Up to 8 options"), "{defaults}");

    let full = screen.after(|mut state| {
        state.settings.open.set(false);
        state.snooze_presets.set(
            (1..=8)
                .map(|hours| SnoozePreset::After {
                    minutes: hours * 60,
                })
                .collect(),
        );
    });
    assert!(!full.contains("Snooze options"), "{full}");
    let full = screen.after(|mut state| state.settings.open.set(true));
    assert!(full.contains(">Reset<"), "{full}");
    assert!(full.contains("Up to 8 options"), "{full}");
    assert!(full.contains("disabled"), "{full}");
    assert_eq!(full.matches(r#"role="group""#).count(), 8, "{full}");
}

#[test]
fn the_editor_follows_presets_that_load_after_it_opens() {
    let mut screen = Screen::new(editor);
    let defaults = screen.after(|mut state| state.settings.open.set(true));
    assert!(!defaults.contains(">Reset<"), "{defaults}");

    screen.after(durations);
    let loaded = screen.after(|_| {});

    assert_eq!(loaded.matches(r#"role="group""#).count(), 2, "{loaded}");
    assert!(loaded.contains(">Reset<"), "{loaded}");
}

#[test]
fn the_editor_says_why_the_menu_leaves_a_row_out() {
    let mut screen = Screen::new(editor);
    let html = screen.after(|mut state| {
        state.snooze_presets.set(vec![
            SnoozePreset::After { minutes: 60 },
            SnoozePreset::After { minutes: 60 },
        ]);
        state.settings.open.set(true);
    });
    assert!(html.contains("Duplicate of an option above"), "{html}");
    assert!(
        html.contains("Menu now: In 1 hour · Indefinitely"),
        "{html}"
    );
}

fn dialog() -> Element {
    rsx! {
        CustomSnoozeSlot {}
    }
}

#[test]
fn the_custom_dialog_opens_on_a_date_an_hour_ahead_and_closes() {
    let mut screen = Screen::new(dialog);
    let html = screen.after(|mut state| {
        state.custom_snooze.set(Some((
            ThreadId::from_stored("ticket:OPS-1".to_owned()),
            MenuKind::Snooze,
        )));
    });
    assert!(html.contains(r#"role="dialog""#), "{html}");
    assert!(html.contains("aria-pressed=true>Date and time"), "{html}");
    assert!(
        html.contains(&format!(r#"id="{CUSTOM_FIRST_FIELD}""#)),
        "{html}"
    );
    let hour_ahead = local_now()
        .checked_add(SignedDuration::from_hours(1))
        .expect("in range");
    let today = local_now().date().to_string();
    assert!(html.contains(&format!(r#"min="{today}""#)), "{html}");
    assert!(html.contains(&hour_ahead.date().to_string()), "{html}");

    let closed = screen.after(|mut state| state.custom_snooze.set(None));
    assert!(!closed.contains(r#"role="dialog""#), "{closed}");
}

#[test]
fn the_custom_dialog_sets_a_reminder_for_a_waiting_item() {
    let mut screen = Screen::new(dialog);
    let html = screen.after(|mut state| {
        state.custom_snooze.set(Some((
            ThreadId::from_stored("ticket:OPS-1".to_owned()),
            MenuKind::Remind,
        )));
    });
    assert!(html.contains("Custom reminder"), "{html}");
    assert!(html.contains(">Remind</button>"), "{html}");
    assert!(!html.contains("Snooze for"), "{html}");
}
