use super::*;
use crate::{
    api::SourceStatus,
    bench,
    domain::{Thread, ThreadId, ThreadState},
    ui::{
        navigator::{Panels, RailView, Side},
        shortcuts::{keymap::Command, run::Focused},
        view::{Section, Shelf},
    },
};
use claims::assert_ok;
use dioxus::core::{Mutation, Mutations};
use jiff::Timestamp;
use rstest::rstest;
use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

fn bench_inbox(revision: u64, threads: Arc<[Arc<Thread>]>) -> Inbox {
    let now: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
    Inbox {
        generation: 0,
        revision,
        threads,
        sources: vec![SourceStatus {
            name: "Jira".to_owned(),
            configured: true,
            last_synced_at: Some(now),
            last_error: None,
        }],
        setup: Vec::new(),
        needs_config: false,
        fixtures: false,
        mention_names: Vec::new(),
    }
}

/// Replace only `OPS-4` while reusing the existing `Arc<Thread>` pointers for
/// the other 199 threads, matching `SyncService::rebuild_and_publish`.
fn update_single_thread(base: &[Arc<Thread>], title_suffix: &str) -> Arc<[Arc<Thread>]> {
    base.iter()
        .map(|thread| {
            if thread.id.as_str() == "ticket:OPS-4" {
                let mut updated = (**thread).clone();
                updated.title = format!("Harden background sync retry queue {title_suffix} #4");
                Arc::new(updated)
            } else {
                Arc::clone(thread)
            }
        })
        .collect()
}

#[derive(Clone)]
struct HarnessProps {
    initial: Inbox,
    handle: Rc<RefCell<Option<AppState>>>,
}

impl PartialEq for HarnessProps {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.handle, &other.handle)
    }
}

#[allow(non_snake_case)]
fn TestHarness(props: HarnessProps) -> Element {
    let HarnessProps { initial, handle } = props;
    let mut state = use_app_state(initial);
    use_hook(|| state.section.set(Section::Inbox));
    *handle.borrow_mut() = Some(state);
    rsx! {
        Outline {}
        Shelves {}
    }
}

/// The text nodes `mutations` creates
fn created_text(mutations: &Mutations) -> Vec<&str> {
    mutations
        .edits
        .iter()
        .filter_map(|edit| match edit {
            Mutation::CreateTextNode { value, .. } => Some(value.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn opening_shelves_lists_them_below_my_work_and_pages_settled() {
    let handle: Rc<RefCell<Option<AppState>>> = Rc::new(RefCell::new(None));
    let threads: Arc<[Arc<Thread>]> = bench::threads().into();
    let title_in = |state: fn(ThreadState) -> bool| -> HashSet<String> {
        threads
            .iter()
            .filter(|thread| state(thread.state))
            .map(|thread| thread.title.clone())
            .collect()
    };
    let snoozed = title_in(|state| matches!(state, ThreadState::Snoozed { .. }));
    let settled = title_in(|state| matches!(state, ThreadState::Settled { .. }));
    let mut vdom = VirtualDom::new_with_props(
        TestHarness,
        HarnessProps {
            initial: bench_inbox(1, Arc::clone(&threads)),
            handle: Rc::clone(&handle),
        },
    );
    vdom.rebuild(&mut Mutations::default());
    let state = handle.borrow().expect("state initialized");
    vdom.in_runtime(|| state.toggle_shelf(Shelf::Snoozed));
    assert_eq!(*state.shelves.peek(), None, "inert until the shelves load");
    let mut shelves = state.shelves;
    vdom.in_runtime(|| shelves.set(Some(HashSet::new())));

    vdom.in_runtime(|| state.toggle_shelf(Shelf::Snoozed));
    let mut opened = Mutations::default();
    vdom.render_immediate(&mut opened);
    let shown = created_text(&opened);
    assert_eq!(
        shown.iter().filter(|text| snoozed.contains(**text)).count(),
        snoozed.len()
    );
    assert!(
        !opened
            .edits
            .iter()
            .any(|edit| matches!(edit, Mutation::Remove { .. })),
        "opening a shelf keeps My work in place"
    );

    vdom.in_runtime(|| state.toggle_shelf(Shelf::Settled));
    let mut paged = Mutations::default();
    vdom.render_immediate(&mut paged);
    let shown = created_text(&paged);
    assert_eq!(
        shown.iter().filter(|text| settled.contains(**text)).count(),
        10
    );
    assert!(shown.contains(&"Show 25 more"));

    vdom.in_runtime(|| state.toggle_shelf(Shelf::Snoozed));
    vdom.render_immediate(&mut Mutations::default());
    assert_eq!(
        *state.shelves.peek(),
        Some(HashSet::from([Shelf::Settled])),
        "a second click closes only its own shelf"
    );
}

#[allow(non_snake_case)]
fn ShellHarness(props: HarnessProps) -> Element {
    let HarnessProps { initial, handle } = props;
    let state = use_app_state(initial);
    *handle.borrow_mut() = Some(state);
    // The desk stands in for the workspace without the Settings screen,
    // which would load the real config
    rsx! {
        Desk { covered: (state.settings.open)() }
    }
}

/// The whole screen on fixture threads, with the webview's storage
/// loaded empty
pub(super) struct Screen {
    vdom: VirtualDom,
    pub(super) state: AppState,
    threads: Arc<[Arc<Thread>]>,
    revision: u64,
}

impl Screen {
    /// On My work
    fn new(threads: Vec<Thread>) -> Self {
        let mut screen = Self::start(threads);
        screen.after(|state| state.show(Section::Inbox));
        screen
    }

    /// As the app starts
    pub(super) fn start(threads: Vec<Thread>) -> Self {
        let threads = threads.into_iter().map(Arc::new).collect::<Arc<[_]>>();
        let handle: Rc<RefCell<Option<AppState>>> = Rc::new(RefCell::new(None));
        let mut vdom = VirtualDom::new_with_props(
            ShellHarness,
            HarnessProps {
                initial: bench_inbox(1, Arc::clone(&threads)),
                handle: Rc::clone(&handle),
            },
        );
        vdom.rebuild(&mut Mutations::default());
        let state = handle.borrow().expect("state initialized");
        let mut screen = Self {
            vdom,
            state,
            threads,
            revision: 1,
        };
        screen.after(|mut state| {
            state.shelves.set(Some(HashSet::new()));
            state.pins.set(Some(Vec::new()));
            state.panels.set(Some(Panels::default()));
        });
        screen
    }

    pub(super) fn after(&mut self, change: impl FnOnce(AppState)) -> String {
        let state = self.state;
        self.vdom.in_runtime(|| change(state));
        self.vdom.render_immediate(&mut Mutations::default());
        dioxus::ssr::render(&self.vdom)
    }

    /// Runs `change` without rendering what it did
    pub(super) fn in_runtime(&self, change: impl FnOnce()) {
        self.vdom.in_runtime(change);
    }

    /// Delivers `threads` as a newer inbox, as a sync does
    pub(super) fn sync(&mut self, threads: Vec<Thread>) -> String {
        self.threads = threads.into_iter().map(Arc::new).collect();
        self.revision = self.revision.saturating_add(1);
        let inbox = bench_inbox(self.revision, Arc::clone(&self.threads));
        self.after(|state| state.receive(inbox))
    }

    pub(super) fn id(&self, title: &str) -> ThreadId {
        self.threads
            .iter()
            .find(|thread| thread.title == title)
            .unwrap_or_else(|| panic!("no fixture {title}"))
            .id
            .clone()
    }

    /// The title of the item open from the start, the most recent in
    /// My work
    fn first_title(&self) -> String {
        let first = self.active().expect("an item open from the start");
        self.threads
            .iter()
            .find(|thread| thread.id == first)
            .map(|thread| thread.title.clone())
            .expect("the open item")
    }

    pub(super) fn active(&self) -> Option<ThreadId> {
        let state = self.state;
        self.vdom.in_runtime(|| state.active())
    }
}

pub(super) fn fixture_threads() -> Vec<Thread> {
    let now: Timestamp = assert_ok!("2026-12-10T12:00:00Z".parse());
    crate::fixtures::threads(now).expect("fixture threads")
}

pub(super) fn details_of(title: &str) -> String {
    format!(r#"aria-label="Details of {title}""#)
}

const ACTIVITY: &str = r#"aria-label="Activity""#;

#[test]
fn details_follow_the_open_item_and_a_chosen_activity_page_survives_syncs() {
    let mut screen = Screen::new(fixture_threads());
    let first = screen.first_title();
    let first = first.as_str();
    let second = "Hold expiry";
    let html = screen.after(|_| {});
    assert!(
        html.contains(&details_of(first)),
        "the expanded item: {html}"
    );

    let html = screen.after(|state| state.show_rail(RailView::Activity));
    assert!(html.contains(ACTIVITY), "{html}");
    let html = screen.sync(fixture_threads());
    assert!(html.contains(ACTIVITY), "a sync keeps the user's page");
    let first_id = screen.id(first);
    let html = screen.after(|state| state.activate(first_id));
    assert!(html.contains(ACTIVITY), "the same item keeps the page");

    let second_id = screen.id(second);
    let toggled = second_id.clone();
    let html = screen.after(|state| state.toggle(&toggled));
    assert!(html.contains(&details_of(second)), "{html}");

    let html = screen.after(|state| state.show_rail(RailView::Activity));
    assert!(html.contains(ACTIVITY));
    let toggled = second_id;
    let html = screen.after(|state| state.toggle(&toggled));
    assert!(
        html.contains(ACTIVITY),
        "closing hands over to the previous item on the same page"
    );
    assert_eq!(screen.active(), Some(screen.id(first)));
    let html = screen.after(|state| state.show_rail(RailView::Details));
    assert!(html.contains(&details_of(first)));

    let toggled = screen.id(first);
    let html = screen.after(|state| state.toggle(&toggled));
    assert!(html.contains("Recent activity"), "{html}");
    assert_eq!(screen.active(), None);
}

#[test]
fn items_open_in_another_section_or_a_closed_shelf_do_not_take_the_right_sidebar() {
    let mut screen = Screen::new(fixture_threads());
    let first_title = screen.first_title();
    let first = screen.id(&first_title);
    let html = screen.after(|state| state.show(Section::Todo));
    assert!(html.contains("Recent activity"), "{html}");
    assert_eq!(screen.active(), None);

    let todo = screen.id("@Me should the welcome email wait until KYC passes?");
    let toggled = todo.clone();
    screen.after(|state| state.toggle(&toggled));
    assert_eq!(screen.active(), Some(todo.clone()));
    let html = screen.after(|state| state.toggle(&todo));
    assert!(
        html.contains("Recent activity"),
        "no hand-over to the hidden item: {html}"
    );

    let html = screen.after(|state| state.show(Section::Inbox));
    assert!(html.contains(&details_of(&first_title)), "{html}");
    assert!(screen.state.expanded.peek().contains(&first));

    let waiting = screen.id("Bulk export endpoint");
    screen.after(|state| state.go_to(&waiting, None));
    assert_eq!(screen.active(), Some(waiting.clone()));
    let html = screen.after(|state| state.set_shelf(Shelf::Waiting, false));
    assert!(html.contains(&details_of(&first_title)), "{html}");
    assert!(screen.state.expanded.peek().contains(&waiting));
}

#[test]
fn a_pin_opens_its_item_where_it_lives_on_its_tab() {
    let mut screen = Screen::new(fixture_threads());
    let waiting = screen.id("Bulk export endpoint");
    let pinned = waiting.clone();
    let html = screen.after(|state| state.toggle_pin(&pinned));
    assert!(html.contains("Unpin Bulk export endpoint"), "{html}");
    assert_eq!(*screen.state.pins.peek(), Some(vec![waiting.clone()]));

    let tab = "ticket:ORB-2071".to_owned();
    let html = screen.after(|state| state.go_to(&waiting, Some(tab.clone())));
    assert_eq!(
        *screen.state.shelves.peek(),
        Some(HashSet::from([Shelf::Waiting]))
    );
    assert_eq!(*screen.state.section.peek(), Section::Inbox);
    assert_eq!(screen.state.tabs.peek().get(&waiting), Some(&tab));
    assert!(html.contains(&details_of("Bulk export endpoint")), "{html}");
    assert!(
        html.contains(r#"class="nav-pin" aria-current="true""#),
        "the open pin is marked: {html}"
    );

    let pinned = waiting.clone();
    let html = screen.after(|state| state.toggle_pin(&pinned));
    assert!(!html.contains("Unpin Bulk export endpoint"));
}

#[test]
fn showing_a_settled_item_past_the_first_page_lists_its_page() {
    let threads = bench::threads()
        .iter()
        .map(|thread| (**thread).clone())
        .collect::<Vec<_>>();
    let mut screen = Screen::new(threads);
    let eleventh = screen
        .state
        .groups
        .peek()
        .settled
        .get(10)
        .expect("an 11th settled item")
        .id
        .clone();
    let item = format!(r#"id="item-{eleventh}""#);
    let html = screen.after(|state| state.set_shelf(Shelf::Settled, true));
    assert!(!html.contains(&item), "the first page stops at ten");

    let html = screen.after(|state| state.go_to(&eleventh, None));
    assert!(html.contains(&item), "{html}");
    assert_eq!(*screen.state.settled_shown.peek(), 35, "whole pages");
    assert_eq!(screen.active(), Some(eleventh));
    assert!(html.contains("Show 15 more"), "paging goes on from there");
}

#[rstest]
#[case::closing_it(false)]
#[case::searching_away(true)]
fn an_item_read_while_open_stays_in_the_unread_list_until_it_closes_or_the_list_changes(
    #[case] search: bool,
) {
    let unread_at: Timestamp = assert_ok!("2026-12-01T00:00:00Z".parse());
    let mark = |threads: &mut Vec<Thread>, unread: bool| {
        for thread in threads
            .iter_mut()
            .filter(|thread| thread.title == "Hold expiry")
        {
            for context in &mut thread.contexts {
                context.unread = unread.then_some(unread_at);
            }
        }
    };
    let mut threads = fixture_threads();
    mark(&mut threads, true);
    let mut screen = Screen::new(threads);
    let id = screen.id("Hold expiry");
    screen.after(|state| state.show(Section::Unread));
    let toggled = id.clone();
    screen.after(|state| state.toggle(&toggled));
    screen.after(|state| state.show_rail(RailView::Activity));

    // The dwell holds the item, then the read comes back with a sync
    let thread = screen
        .threads
        .iter()
        .find(|thread| thread.id == id)
        .map(Arc::clone)
        .expect("the item");
    let seen = view::unread_activity(std::iter::once(&*thread), |_| true);
    screen.after(|state| state.hold_seen(&seen));
    let mut read = fixture_threads();
    mark(&mut read, false);
    let html = screen.sync(read);
    assert!(html.contains(r#"id="item-ticket:ORB-2112""#), "{html}");
    assert!(html.contains(ACTIVITY), "the user's page holds");
    let groups = screen.state.groups.peek().clone();
    assert!(groups.unread.is_empty(), "counts follow what is unread");

    let html = if search {
        screen.after(|state| state.set_query(Some("nothing like it".to_owned())));
        screen.after(|state| state.set_query(None))
    } else {
        screen.after(|state| state.toggle(&id))
    };
    assert!(!html.contains(r#"id="item-ticket:ORB-2112""#), "{html}");
}

#[test]
fn an_unread_shelved_item_in_the_unread_list_shows_once() {
    let unread_at: Timestamp = assert_ok!("2026-12-01T00:00:00Z".parse());
    let mut threads = fixture_threads();
    for thread in threads
        .iter_mut()
        .filter(|thread| thread.title == "Bulk export endpoint")
    {
        for context in &mut thread.contexts {
            context.unread = Some(unread_at);
        }
    }
    let mut screen = Screen::new(threads);
    let id = screen.id("Bulk export endpoint");
    screen.after(|state| state.show(Section::Unread));
    let html = screen.after(|state| state.toggle_shelf(Shelf::Waiting));
    assert_eq!(
        html.matches(&format!(r#"id="item-{id}""#)).count(),
        1,
        "{html}"
    );
    assert!(screen.state.visible.peek().contains(&id));
}

#[test]
fn details_follow_a_direct_switch_between_items() {
    let mut screen = Screen::new(fixture_threads());
    let first = screen.active().expect("an open item");
    screen.after(|state| state.toggle_pin(&first));
    let other = screen.id("Hold expiry");
    let html = screen.after(|state| state.toggle(&other));
    assert!(html.contains(&details_of("Hold expiry")), "{html}");
    let (_, rail) = html.split_once(r#"id="rail""#).expect("the right sidebar");
    assert!(
        rail.contains("Pin</button>") && !rail.contains("Unpin"),
        "the details show the new item's pin: {rail}"
    );
}

#[rstest]
#[case::in_the_sidebar(true, true, false)]
#[case::above_the_outline_without_the_sidebar(true, false, true)]
#[case::above_the_outline_in_a_narrow_window(false, true, true)]
fn the_search_key_opens_the_search_in_view(
    #[case] wide: bool,
    #[case] sidebar: bool,
    #[case] opens_bar: bool,
) {
    let mut screen = Screen::new(fixture_threads());
    if !sidebar {
        screen.after(|state| state.toggle_panel(Side::Left));
    }
    let on = Focused {
        wide,
        ..Focused::default()
    };
    let html = screen.after(|state| state.run(Command::Search, &on));
    assert_eq!(html.contains(r#"aria-label="Find work""#), opens_bar);
}

#[test]
fn hidden_sidebars_stay_hidden_and_narrow_windows_open_them_on_demand() {
    let mut screen = Screen::new(fixture_threads());
    let html = screen.after(|state| state.toggle_panel(Side::Left));
    assert_eq!(
        *screen.state.panels.peek(),
        Some(Panels {
            left: false,
            right: true
        })
    );
    assert!(
        html.contains(
            r#"id="navigator" class="side-panel side-left" aria-label="Workspace" data-collapsed="""#
        ),
        "{html}"
    );
    assert!(html.contains(r#"aria-label="Show navigation""#));
    assert!(
        !html.contains(r#"class="btn-icon panel-narrow" data-tip="Settings"#)
            && !html.contains(r#"class="btn-icon panel-narrow" data-tip="Draft standup"#),
        "the header takes over the navigator's tools in wide windows: {html}"
    );

    let other = screen.id("Hold expiry");
    let html = screen.after(|state| state.toggle(&other));
    assert!(html.contains(&details_of("Hold expiry")));
    assert!(
        !html.contains("data-drawer"),
        "opening an item opens no drawer"
    );

    let under_drawer = r#"class="flex min-w-0 flex-1 flex-col" inert="true""#;
    let html = screen.after(|state| state.toggle_drawer(Side::Right));
    assert!(html.contains("data-drawer") && html.contains("drawer-backdrop"));
    assert!(
        html.contains(under_drawer),
        "the outline under it rests: {html}"
    );
    let html = screen.after(|state| state.go_to(&other, None));
    assert!(
        !html.contains("data-drawer") && !html.contains(under_drawer),
        "showing an item closes the drawer"
    );
}

fn sidebar_html<'a>(html: &'a str, id: &str) -> &'a str {
    let marker = format!(r#"id="{id}""#);
    let (_, tail) = html.split_once(&marker).expect("sidebar element");
    tail.split_once("</aside>").expect("sidebar end").0
}

#[test]
fn pr_reviews_keeps_its_own_details_preference() {
    let mut screen = Screen::new(fixture_threads());
    let collapsed = |html: &str| sidebar_html(html, "rail").contains("data-collapsed");
    let html = screen.after(|state| state.show(Section::Reviews));
    assert!(collapsed(&html));
    assert!(!sidebar_html(&html, "navigator").contains("data-collapsed"));

    let html = screen.after(|state| state.set_query(Some("hold".to_owned())));
    assert!(!collapsed(&html));
    let html = screen.after(|state| state.set_query(None));
    assert!(collapsed(&html));

    let html = screen.after(|state| state.toggle_panel(Side::Right));
    assert!(!collapsed(&html));
    screen.after(|state| state.show(Section::Inbox));
    let html = screen.after(|state| state.toggle_panel(Side::Right));
    assert!(collapsed(&html));
    let html = screen.after(|state| state.show(Section::Reviews));
    assert!(!collapsed(&html));

    let wide = Focused {
        wide: true,
        ..Focused::default()
    };
    let html = screen.after(|state| state.run(Command::RightSidebar, &wide));
    assert!(collapsed(&html));
    let html = screen.after(|state| state.run(Command::RightSidebar, &Focused::default()));
    assert!(sidebar_html(&html, "rail").contains("data-drawer"));
    assert_eq!(
        *screen.state.panels.peek(),
        Some(Panels {
            left: true,
            right: false
        })
    );
}

#[test]
fn pr_reviews_shows_pins_and_counts_only_when_present() {
    let mut screen = Screen::new(fixture_threads());
    let html = screen.after(|state| state.show(Section::Reviews));
    let nav = sidebar_html(&html, "navigator");
    assert!(!nav.contains("Pinned"));
    assert!(!nav.contains(">0</span>"));
    assert!(nav.contains("PR reviews"));
    assert!(nav.contains(r#"class="nav-count"#));

    let waiting = screen.id("Bulk export endpoint");
    let html = screen.after(|state| state.toggle_pin(&waiting));
    let nav = sidebar_html(&html, "navigator");
    assert!(nav.contains("Pinned"));
    assert!(nav.contains("Unpin Bulk export endpoint"));

    let html = screen.after(|state| state.show(Section::MyPrs));
    let nav = sidebar_html(&html, "navigator");
    assert!(nav.contains(">GitHub<"));
    assert!(nav.contains(">0</span>"));
}

#[test]
fn settings_leave_both_sidebars_and_their_drawers_inert() {
    let mut screen = Screen::new(fixture_threads());
    screen.after(|state| state.toggle_drawer(Side::Right));
    let html = screen.after(|mut state| state.settings.open.set(true));
    assert!(
        html.starts_with(r#"<div class="isolate flex min-h-0 flex-1" inert="true">"#),
        "the desk under the settings is inert: {html}"
    );
    for part in [
        r#"id="navigator""#,
        r#"id="rail""#,
        "drawer-backdrop",
        "data-motion-scroll",
    ] {
        assert!(html.contains(part), "{part} is missing: {html}");
    }
}

#[test]
fn receive_ignores_same_or_older_revisions_and_updates_newer() {
    let handle: Rc<RefCell<Option<AppState>>> = Rc::new(RefCell::new(None));
    let base_threads: Arc<[Arc<Thread>]> = bench::threads().into();
    let initial = bench_inbox(2, Arc::clone(&base_threads));
    let mut vdom = VirtualDom::new_with_props(
        TestHarness,
        HarnessProps {
            initial,
            handle: Rc::clone(&handle),
        },
    );
    vdom.rebuild(&mut Mutations::default());
    let state = handle.borrow().expect("state initialized");

    // Same revision or older revision causes zero mutations.
    for rev in [1, 2] {
        let older = bench_inbox(rev, Arc::clone(&base_threads));
        vdom.in_runtime(|| state.receive(older));
        let mut m = Mutations::default();
        vdom.render_immediate(&mut m);
        assert_eq!(m.edits.len(), 0);
    }

    // Newer revision with one changed thread updates the DOM.
    let updated = bench_inbox(3, update_single_thread(&base_threads, "v2"));
    vdom.in_runtime(|| state.receive(updated));
    let mut m = Mutations::default();
    vdom.render_immediate(&mut m);
    assert_ne!(m.edits.len(), 0);
}

#[test]
#[ignore = "manual performance benchmark"]
fn benchmark_ui_vdom_renders_200_threads() {
    const ITERATIONS: usize = 50;

    let handle: Rc<RefCell<Option<AppState>>> = Rc::new(RefCell::new(None));
    let base_threads: Arc<[Arc<Thread>]> = bench::threads().into();
    let initial = bench_inbox(1, Arc::clone(&base_threads));
    let id_b = initial
        .threads
        .iter()
        .filter(|t| t.state == ThreadState::Inbox)
        .nth(1)
        .expect("inbox thread b")
        .id
        .clone();

    let mut vdom = VirtualDom::new_with_props(
        TestHarness,
        HarnessProps {
            initial: initial.clone(),
            handle: Rc::clone(&handle),
        },
    );
    let mut mutations = Mutations::default();
    let mount_start = Instant::now();
    vdom.rebuild(&mut mutations);
    let mount_ms = mount_start.elapsed().as_secs_f64() * 1000.0;
    let mount_edits = mutations.edits.len();

    let state = handle.borrow().expect("state initialized");

    // 1. Expanding and collapsing one item while another stays expanded.
    // An even number of toggles leaves it as it was.
    let mut toggle_times = Vec::with_capacity(ITERATIONS);
    let mut toggle_edits = 0_usize;
    for _ in 0..ITERATIONS {
        let t = Instant::now();
        vdom.in_runtime(|| state.toggle(&id_b));
        let mut m = Mutations::default();
        vdom.render_immediate(&mut m);
        toggle_times.push(t.elapsed());
        toggle_edits = m.edits.len();
    }

    // 2. Receiving an unchanged revision (e.g. duplicate/stale payload)
    let mut same_rev_times = Vec::with_capacity(ITERATIONS);
    let mut same_rev_edits = 0_usize;
    for _ in 0..ITERATIONS {
        let copy = initial.clone();
        let t = Instant::now();
        vdom.in_runtime(|| state.receive(copy));
        let mut m = Mutations::default();
        vdom.render_immediate(&mut m);
        same_rev_times.push(t.elapsed());
        same_rev_edits = m.edits.len();
    }

    // 3. Updating a collapsed thread (OPS-4) while another is expanded
    let variant_a = update_single_thread(&base_threads, "v1");
    let variant_b = update_single_thread(&base_threads, "v2");
    let mut unrelated_update_times = Vec::with_capacity(ITERATIONS);
    let mut unrelated_edits = 0_usize;
    let end_rev = u64::try_from(ITERATIONS)
        .expect("iterations fit u64")
        .saturating_add(1);
    for step in 2..=end_rev {
        let threads = if step.is_multiple_of(2) {
            Arc::clone(&variant_b)
        } else {
            Arc::clone(&variant_a)
        };
        let updated = bench_inbox(step, threads);
        let t = Instant::now();
        vdom.in_runtime(|| state.receive(updated));
        let mut m = Mutations::default();
        vdom.render_immediate(&mut m);
        unrelated_update_times.push(t.elapsed());
        unrelated_edits = m.edits.len();
    }

    let print = |label: &str, mut samples: Vec<Duration>, edits: usize| {
        samples.sort_unstable();
        let count = u32::try_from(samples.len()).expect("fits u32");
        let total_ms: f64 = samples.iter().map(|d| d.as_secs_f64() * 1000.0).sum();
        let p50_ms = samples[samples.len() / 2].as_secs_f64() * 1000.0;
        let mean_ms = total_ms / f64::from(count);
        println!("{label}: p50={p50_ms:.4} mean={mean_ms:.4} edits={edits}");
    };
    println!("BENCHMARK_UI_VDOM_200_THREADS mount_ms={mount_ms:.3} mount_edits={mount_edits}");
    print("toggle_expand_ms", toggle_times, toggle_edits);
    print("same_revision_receive_ms", same_rev_times, same_rev_edits);
    print(
        "unrelated_thread_update_ms",
        unrelated_update_times,
        unrelated_edits,
    );
}
