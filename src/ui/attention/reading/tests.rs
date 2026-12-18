use super::*;
use crate::{
    domain::{Thread, ThreadState},
    ui::{
        attention::tests::{ELZA, HOLDS, RIHARDS},
        tests::{Screen, details_of, fixture_threads},
        view::{Section, Undo},
    },
};
use claims::{assert_none, assert_some, assert_some_eq};
use rstest::rstest;

/// Done replaces a status the user set by hand, so Undo has to put that
/// status back: clearing it instead would leave a source that only the
/// status put on the list off it.
#[rstest]
#[case::put_on_the_list_by_hand(Some(ContextStatus::NeedsReply))]
#[case::asking_by_itself(None)]
fn undoing_done_restores_the_status_the_source_had(#[case] manual: Option<ContextStatus>) {
    let threads = fixture_threads()
        .into_iter()
        .filter(|thread| thread.title == "Payment holds API")
        .map(|mut thread| {
            for entry in &mut thread.contexts {
                entry.manual = manual;
            }
            thread
        })
        .collect();
    let mut screen = Screen::start(threads);
    screen.select(ELZA);
    let request = assert_some!(screen.state.attention.selected_request());
    let ending = assert_some!(Ending::of(&request));
    assert_eq!(ending.restores, manual);

    let state = screen.state;
    let context = ending.context.clone();
    screen.in_runtime(|| {
        let mut toast = state.toast;
        let undo = Undo::Source {
            context: context.clone(),
            restores: ending.restores,
        };
        toast
            .write()
            .show(ending.text.clone(), ending.returns, undo);
        state.undo();
    });
    assert_some_eq!(state.pending_status.peek().as_ref(), &context);
    assert!(!state.toast.peek().visible);
}

#[test]
fn a_fix_outlives_its_source_so_done_ends_nothing() {
    let mut screen = Screen::start(fixture_threads());
    screen.select("Move to In review");
    let request = assert_some!(screen.state.attention.selected_request());
    assert_none!(Ending::of(&request));
}

#[test]
fn selecting_a_request_reads_its_source_and_reaches_the_others() {
    let mut screen = Screen::start(fixture_threads());
    let html = screen.select(ELZA);

    let (_, pane) = assert_some!(html.split_once(r#"id="attention-reading""#));
    assert!(pane.contains("Open in Slack"), "{pane}");
    assert!(pane.contains("Does a hold also block refunds?"), "{pane}");
    assert!(pane.contains("Also on ORB-2108"), "{pane}");
    assert!(pane.contains(RIHARDS), "{pane}");
    assert!(html.contains(&details_of(HOLDS)), "{html}");
    assert_eq!(screen.active(), Some(screen.id(HOLDS)));

    let html = screen.select("Move to In review");
    let (_, pane) = assert_some!(html.split_once(r#"id="attention-reading""#));
    assert!(pane.contains("Open in Jira"), "{pane}");
    assert_eq!(
        pane.matches(">Move to In review</button>").count(),
        1,
        "the fix is offered once: {pane}"
    );
}

#[test]
fn a_note_offers_no_done_as_the_engine_takes_none() {
    let threads = fixture_threads()
        .into_iter()
        .filter(|thread| thread.title == "Dace, QA environment data")
        .map(|thread| Thread {
            state: ThreadState::Inbox,
            ..thread
        })
        .collect();
    let mut screen = Screen::start(threads);
    let html = screen.after(|_| {});
    let (_, pane) = assert_some!(html.split_once(r#"id="attention-reading""#));
    let (pane, _) = assert_some!(pane.split_once(r#"id="rail""#));
    assert_eq!(pane.matches(">Done<").count(), 1, "{pane}");
    assert!(pane.contains("aria-haspopup=\"menu\""), "{pane}");
    assert!(!pane.contains("data-tip=\"Done with this source"), "{pane}");

    let id = screen.id("Dace, QA environment data");
    let html = screen.after(|state| state.toggle_snooze_menu(format!("done-{id}")));
    let (_, pane) = assert_some!(html.split_once(r#"id="attention-reading""#));
    assert!(!pane.contains("Done with this"), "{pane}");
    assert!(pane.contains("Done with the whole work item"), "{pane}");
}

#[test]
fn done_ends_the_source_and_its_menu_holds_the_other_ways_with_their_return() {
    let mut screen = Screen::start(fixture_threads());
    let html = screen.select(ELZA);
    let (_, pane) = assert_some!(html.split_once(r#"id="attention-reading""#));
    assert!(pane.contains("Done</button>"), "{pane}");
    for gone in [
        "Settle</button>",
        "Work item",
        "Waiting</button>",
        ">Snooze<",
    ] {
        assert!(!pane.contains(gone), "{gone} in {pane}");
    }
    assert!(!pane.contains(r#"role="menu""#), "{pane}");

    let id = screen.id(HOLDS);
    let html = screen.after(|state| state.toggle_snooze_menu(format!("done-{id}")));
    let (_, pane) = assert_some!(html.split_once(r#"id="attention-reading""#));
    let rows = [
        "Done with this",
        "Back when someone @mentions you there",
        "Done with all ",
        view::ITEM_RETURNS,
        "Waiting on a reply",
        "Snooze…",
        view::SNOOZE_RETURNS,
    ];
    let positions = rows
        .iter()
        .map(|row| pane.find(row).unwrap_or_else(|| panic!("{row} in {pane}")))
        .collect::<Vec<_>>();
    assert!(positions.is_sorted(), "{pane}");
    assert!(pane.contains(&format!(r#"id="done-{id}-3""#)), "{pane}");

    // Snooze… swaps the menu for the presets, which the Snooze key opens too.
    let html = screen.after(|state| state.toggle_snooze_menu(format!("snooze-detail-{id}")));
    let (_, pane) = assert_some!(html.split_once(r#"id="attention-reading""#));
    assert!(!pane.contains("Waiting on a reply"), "{pane}");
    assert!(pane.contains("Custom…"), "{pane}");
    assert!(
        pane.contains(&format!(r#"aria-labelledby="done-{id}-trigger""#)),
        "{pane}"
    );
}

#[test]
fn opening_the_work_item_shows_it_in_my_work() {
    let mut screen = Screen::start(fixture_threads());
    let id = screen.id(HOLDS);
    screen.after(|state| state.go_to(&id, None));
    assert_eq!(*screen.state.section.peek(), Section::Inbox);
    assert_eq!(screen.active(), Some(id));
}
