use super::*;
use crate::{
    domain::{Context, PullRequest},
    fixtures,
};
use claims::{assert_ok, assert_some};
use jiff::Timestamp;
use rstest::rstest;

pub(super) fn ts(text: &str) -> Timestamp {
    assert_ok!(text.parse())
}

pub(super) const NOW: &str = "2026-12-10T12:00:00Z";

pub(super) fn threads() -> Vec<Arc<Thread>> {
    assert_some!(fixtures::threads(ts(NOW)))
        .into_iter()
        .map(Arc::new)
        .collect()
}

fn by_title(threads: &[Arc<Thread>], title: &str) -> Arc<Thread> {
    Arc::clone(assert_some!(
        threads.iter().find(|thread| thread.title == title)
    ))
}

pub(super) fn id(name: &str) -> ThreadId {
    ThreadId::from_stored(name.to_owned())
}

fn mark_unread(thread: &Thread) -> Arc<Thread> {
    let mut thread = thread.clone();
    if let Some(context) = thread.contexts.first_mut() {
        context.unread = Some(ts("2026-12-01T00:00:00Z"));
    }
    Arc::new(thread)
}

pub(super) fn pr_thread(threads: &[Arc<Thread>]) -> Thread {
    (*by_title(threads, "Payment holds API")).clone()
}

pub(super) fn with_pr(thread: &mut Thread, change: impl FnOnce(&mut PullRequest)) {
    for context in &mut thread.contexts {
        if let Context::PullRequest(pr) = &mut context.context {
            change(pr);
            return;
        }
    }
}

#[rstest]
#[case::from_details(RailView::Details)]
#[case::from_activity(RailView::Activity)]
fn closing_the_active_item_hands_over_on_the_same_page(#[case] page: RailView) {
    let mut focus = Focus::new([id("a")]);
    focus.activate(id("b"), |_| true);
    focus.activate(id("c"), |_| true);
    focus.activate(id("b"), |_| true);
    focus.show(page);

    focus.close(&id("b"));
    assert_eq!(
        focus.active(|_| true),
        Some(&id("c")),
        "most recent open one"
    );
    assert_eq!(focus.view(true), page);

    focus.close(&id("c"));
    focus.close(&id("a"));
    assert_eq!(focus.active(|_| true), None);
    assert_eq!(focus.view(false), RailView::Activity);
    focus.activate(id("d"), |_| true);
    assert_eq!(focus.view(true), RailView::Details);
}

#[test]
fn working_in_the_item_the_sidebar_follows_keeps_activity() {
    let mut focus = Focus::new([id("a")]);
    focus.activate(id("b"), |_| true);
    let visible = |id: &ThreadId| id.as_str() != "b";
    focus.show(RailView::Activity);
    assert_eq!(focus.active(visible), Some(&id("a")));
    assert_eq!(focus.view(true), RailView::Activity);
    focus.activate(id("a"), visible);
    assert_eq!(focus.view(true), RailView::Activity, "a already showed");
    assert_eq!(focus.active(|_| true), Some(&id("a")));

    focus.activate(id("c"), visible);
    assert_eq!(focus.view(true), RailView::Details);
}

#[test]
fn unread_lists_keep_items_read_while_open_and_count_only_unread() {
    let threads = threads();
    let read = by_title(&threads, "Hold expiry");
    let unread = mark_unread(&by_title(&threads, "Payment holds API"));
    let all: Vec<Arc<Thread>> = vec![Arc::clone(&read), Arc::clone(&unread)];
    let groups = Groups::of(&all);
    let listing = |held: &HashSet<ThreadId>, section, unread_only| {
        outline_threads(Listing {
            threads: &all,
            groups: &groups,
            section,
            query: None,
            unread_only,
            held,
        })
        .iter()
        .map(|thread| thread.title.clone())
        .collect::<Vec<_>>()
    };
    let none = HashSet::new();
    assert_eq!(
        listing(&none, Section::Unread, false),
        ["Payment holds API"]
    );
    assert_eq!(groups.unread.len(), 1);

    let held = HashSet::from([read.id.clone()]);
    assert_eq!(
        listing(&held, Section::Unread, false),
        ["Payment holds API", "Hold expiry"]
    );
    assert_eq!(
        listing(&held, Section::Inbox, true),
        ["Payment holds API", "Hold expiry"]
    );
    assert_eq!(listing(&none, Section::Inbox, true), ["Payment holds API"]);
    assert_eq!(
        listing(&held, Section::Inbox, false).len(),
        2,
        "held items change only unread lists"
    );
}

#[test]
fn pull_request_lists_hold_each_thread_once_and_skip_settled() {
    let threads = threads();
    let groups = Groups::of(&threads);
    let titles = |list: &[Arc<Thread>]| -> Vec<String> {
        list.iter().map(|thread| thread.title.clone()).collect()
    };
    // Hold expiry has two of the user's pull requests
    let mine = titles(&groups.my_prs);
    assert_eq!(
        mine.iter().filter(|title| *title == "Hold expiry").count(),
        1
    );
    assert!(mine.contains(&"Payment holds API".to_owned()), "{mine:?}");
    assert!(
        !mine.contains(&"Invoice footer".to_owned()),
        "merged: {mine:?}"
    );
    let reviews = titles(&groups.reviews);
    assert!(
        reviews.contains(&"Retry failed webhook deliveries".to_owned()),
        "{reviews:?}"
    );
    assert!(
        groups
            .reviews
            .iter()
            .all(|thread| !matches!(thread.state, ThreadState::Settled { .. }))
    );
}

#[rstest]
#[case::listed("Payment holds API", true, Section::Unread, false, Route::default())]
#[case::other_section("Payment holds API", false, Section::Todo, false, Route { section: Some(Section::Inbox), ..Route::default() })]
#[case::filtered_out_as_read("Payment holds API", false, Section::Inbox, true, Route { show_read: true, ..Route::default() })]
#[case::not_in_results("Payment holds API", false, Section::Inbox, false, Route { close_search: true, ..Route::default() })]
#[case::on_a_shelf(
    "Bulk export endpoint",
    false,
    Section::Inbox,
    false,
    Route { close_search: true, shelf: Some(Shelf::Waiting), ..Route::default() }
)]
fn showing_an_item_moves_only_when_the_outline_does_not_list_it(
    #[case] title: &str,
    #[case] listed: bool,
    #[case] section: Section,
    #[case] unread_only: bool,
    #[case] expected: Route,
) {
    let threads = threads();
    let thread = by_title(&threads, title);
    let searching = expected.close_search;
    assert_eq!(
        route(&thread, listed, section, searching, unread_only),
        expected
    );
}

#[rstest]
#[case::last_of_first_page(9, SETTLED_FIRST)]
#[case::eleventh(10, 35)]
#[case::last_of_second_page(34, 35)]
#[case::third_page(35, 60)]
fn settled_paging_reaches_the_item_in_whole_pages(#[case] index: usize, #[case] expected: usize) {
    assert_eq!(settled_shown_for(index), expected);
}

#[test]
fn pins_keep_their_order_once_each_and_skip_gone_items() {
    let threads = threads();
    let first = by_title(&threads, "Hold expiry").id.clone();
    let second = by_title(&threads, "Payment holds API").id.clone();
    let pins = sanitize_pins(vec![
        first.clone(),
        second.clone(),
        first.clone(),
        id("ticket:GONE-1"),
    ]);
    assert_eq!(pins.len(), 3);
    let shown = pinned(&pins, &threads)
        .iter()
        .map(|thread| thread.id.clone())
        .collect::<Vec<_>>();
    assert_eq!(shown, [first, second]);
}
