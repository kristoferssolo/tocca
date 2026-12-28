//! The main screen: the user's work as an outline whose items expand in place.

// `#[component]` derives `Props`, which emits an empty enum for every
// component and trips this lint.
#![allow(clippy::empty_enums)]

mod attention;
mod detail;
mod icons;
mod navigator;
mod outline;
mod settings;
mod shortcuts;
mod sidebars;
mod snooze;
mod standup;
mod state;
mod time;
mod title_bar;
mod view;

#[cfg(feature = "server")]
use crate::backend;
use crate::{
    api::{self, Inbox},
    ui::{
        outline::{Outline, ReadMenu, UndoToast},
        settings::SettingsSlot,
        shortcuts::{keymap::Keymap, use_shortcuts},
        sidebars::{DrawerBackdrop, Navigator, Rail},
        snooze::{CustomSnoozeSlot, presets},
        standup::Standup,
        state::{AppState, Starting, use_app_state},
        title_bar::TitleBar,
        view::{Phase, Replay, Shelf},
    },
};
use dioxus::{core::spawn_forever, prelude::*};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

const FAVICON: Asset = asset!("/assets/favicon.ico");
const TAILWIND_CSS: Asset = asset!("/assets/tailwind.css");
const SIDEBAR_MOTION_JS: Asset = asset!("/assets/sidebar-motion.js");
const TOOLTIP_JS: Asset = asset!("/assets/tooltip.js");

/// Webview `localStorage` keys for UI preferences that last across restarts.
const TAB_ORDER_KEY: &str = "tocca.tab-order";
const SHELVES_KEY: &str = "tocca.sidebar-shelves";
const PINS_KEY: &str = "tocca.pins";
const PANELS_KEY: &str = "tocca.panels";
const PRESETS_KEY: &str = "tocca.snooze-presets";
const KEYMAP_KEY: &str = "tocca.keybindings";

/// Read preferences together but decode each separately so a malformed
/// entry cannot reset the others.
const LOAD_PREFS_SCRIPT: &str = "const prefs = {}; \
    for (const key of await dioxus.recv()) { \
        const value = localStorage.getItem(key); \
        if (value !== null) prefs[key] = value; \
    } return prefs;";

const SAVE_STORAGE_SCRIPT: &str = "const [key, value] = await dioxus.recv(); \
    localStorage.setItem(key, JSON.stringify(value)); return true;";

/// Sends `true` each time the window narrows past a width where one of the
/// sidebars stops fitting beside the outline, or widens past it again.
const WATCH_WIDTH_SCRIPT: &str = "for (const width of ['760px', '1180px']) \
    window.matchMedia(`(width >= ${width})`).addEventListener('change', () => dioxus.send(true)); \
    await new Promise(() => {});";

/// Focuses the element whose id it receives once it renders.
const FOCUS_AFTER_RENDER_SCRIPT: &str = "const id = await dioxus.recv(); requestAnimationFrame(() => document.getElementById(id)?.focus()); return true;";

/// Scrolls the element whose id it receives into its scroller once it
/// renders, only as far as it needs.
const REVEAL_AFTER_RENDER_SCRIPT: &str = concat!(
    include_str!("reveal.js"),
    "const id = await dioxus.recv(); \
    const find = (tries) => { const element = document.getElementById(id); \
    if (element) reveal(element); \
    else if (tries > 0) requestAnimationFrame(() => find(tries - 1)); }; \
    requestAnimationFrame(() => find(10)); return true;"
);

/// Waits as long as the Undo toast stays up. A webview timer works on every
/// renderer, where a Rust timer would need a runtime per platform.
const TOAST_TIMER_SCRIPT: &str =
    "await new Promise((done) => setTimeout(done, 6000)); return true;";

#[component]
pub fn App() -> Element {
    let inbox = use_resource(api::inbox);
    rsx! {
        document::Link { rel: "icon", href: FAVICON }
        document::Stylesheet { href: TAILWIND_CSS }
        document::Script { src: SIDEBAR_MOTION_JS }
        document::Script { src: TOOLTIP_JS }
        match inbox() {
            None => rsx! {},
            Some(Ok(inbox)) => rsx! {
                Shell { inbox }
            },
            Some(Err(error)) => rsx! {
                p { class: "p-5", "Could not load the inbox: {error_message(&error)}" }
            },
        }
    }
}

/// Starts a webview script with its first message.
fn eval_with(script: &str, value: impl serde::Serialize) -> document::Eval {
    let eval = document::eval(script);
    let _ = eval.send(value);
    eval
}

/// Let the script finish even if the caller disappears in the next render.
fn send_eval(script: &'static str, value: impl serde::Serialize + 'static) {
    spawn_forever(async move {
        let _ = eval_with(script, value).join::<bool>().await;
    });
}

/// Saves `value` in the webview's `localStorage` under `key`.
fn save_storage(key: &'static str, value: impl serde::Serialize + 'static) {
    send_eval(SAVE_STORAGE_SCRIPT, (key, value));
}

/// Move focus only while the caller is still mounted.
fn focus_after_render(dom_id: impl AsRef<str> + 'static) {
    spawn(async move {
        let _ = eval_with(FOCUS_AFTER_RENDER_SCRIPT, dom_id.as_ref())
            .join::<bool>()
            .await;
    });
}

/// Scrolls the element with id `id` into view once it renders.
fn reveal(id: String) {
    send_eval(REVEAL_AFTER_RENDER_SCRIPT, id);
}

/// Adds one to `counter` without subscribing to it, and returns the new count.
fn count_up(mut counter: Signal<u64>) -> u64 {
    let next = counter.peek().wrapping_add(1);
    counter.set(next);
    next
}

/// Which of two identical animation classes to show so that a change in
/// `value` replays the animation. See [`Phase`].
fn use_replay<T: PartialEq + Clone + 'static>(value: T) -> Phase {
    let initial = value.clone();
    let replay = use_hook(|| Rc::new(RefCell::new(Replay::new(initial))));
    replay.borrow_mut().observe(value)
}

/// The message of a server error, without the transport's prefix
fn error_message(error: &ServerFnError) -> String {
    match error {
        ServerFnError::ServerError { message, .. } => message.clone(),
        other => other.to_string(),
    }
}

fn preference<T: serde::de::DeserializeOwned>(
    prefs: &HashMap<String, String>,
    key: &str,
) -> Option<T> {
    serde_json::from_str(prefs.get(key)?).ok()
}

#[component]
fn Shell(inbox: Inbox) -> Element {
    let mut state = use_app_state(inbox);
    use_future(move || async move {
        let keys = [
            TAB_ORDER_KEY,
            SHELVES_KEY,
            PINS_KEY,
            PANELS_KEY,
            PRESETS_KEY,
            KEYMAP_KEY,
        ];
        let prefs = eval_with(LOAD_PREFS_SCRIPT, keys)
            .join::<HashMap<String, String>>()
            .await
            .unwrap_or_default();
        state
            .tab_orders
            .set(preference(&prefs, TAB_ORDER_KEY).unwrap_or_default());
        let shelves = preference(&prefs, SHELVES_KEY);
        state.shelves.set(Some(
            shelves.unwrap_or_else(|| HashSet::from([Shelf::Waiting])),
        ));
        let pins = preference(&prefs, PINS_KEY).unwrap_or_default();
        state.pins.set(Some(navigator::sanitize_pins(pins)));
        state
            .panels
            .set(Some(preference(&prefs, PANELS_KEY).unwrap_or_default()));
        if let Some(stored) = preference(&prefs, PRESETS_KEY) {
            state.snooze_presets.set(presets::sanitize(stored));
        }
        if let Some(stored) = preference(&prefs, KEYMAP_KEY) {
            state.shortcuts.load(Keymap::from_stored(&stored));
        }
    });
    // A drawer left open would come back over the outline the next time the
    // window narrows, so crossing the width closes it.
    use_future(move || async move {
        let mut watch = document::eval(WATCH_WIDTH_SCRIPT);
        while watch.recv::<bool>().await.is_ok() {
            state.close_drawer();
        }
    });
    use_shortcuts();
    // Live updates: in-process desktop waits directly on the sync service
    // watch channel with no 25-second timeout; remote clients long-poll.
    // Either way a restarted backend's inbox arrives at once.
    use_future(move || async move {
        #[cfg(feature = "server")]
        {
            let backends = backend::backends().await;
            loop {
                let (generation, since) = {
                    let inbox = state.inbox.peek();
                    (inbox.generation, inbox.revision)
                };
                state.receive(backends.next_change(generation, since).await);
            }
        }
        #[cfg(not(feature = "server"))]
        loop {
            let (generation, since) = {
                let inbox = state.inbox.peek();
                (inbox.generation, inbox.revision)
            };
            match api::wait_for_change(generation, since).await {
                Ok(Some(inbox)) => state.receive(inbox),
                Ok(None) => {}
                Err(error) => {
                    let mut notice = state.notice;
                    notice.set(Some(format!(
                        "Live updates stopped: {}",
                        error_message(&error)
                    )));
                    break;
                }
            }
        }
    });
    rsx! {
        div { class: "flex h-screen flex-col overflow-hidden bg-canvas text-[13px] leading-[1.45] text-text",
            if cfg!(all(feature = "desktop", target_os = "macos")) {
                TitleBar {}
            }
            Workspace {}
        }
    }
}

/// The outline between the sidebars, with the Settings screen over them
/// while it is open
#[component]
fn Workspace() -> Element {
    let state = use_context::<AppState>();
    // The inbox also waits while a save restarts the backend after Settings
    // closes, so no action reaches the backend being replaced.
    let covered = (state.settings.open)() || state.settings.busy();
    rsx! {
        div { class: "relative flex min-h-0 flex-1 flex-col",
            Desk { covered }
            SettingsSlot {}
        }
    }
}

/// The outline between the sidebars, inert while the Settings screen
/// `covered` it. It stays mounted, so it keeps its scroll position and
/// drafts, and stacks its menus, dialogs and drawers within itself, so none
/// shows over the settings.
#[component]
fn Desk(covered: bool) -> Element {
    let state = use_context::<AppState>();
    // An open drawer covers the outline, so nothing under it takes focus or
    // is read by the dwell.
    let under_drawer = state.drawer.read().is_some();
    rsx! {
        div {
            class: "isolate flex min-h-0 flex-1",
            "inert": covered.then_some("true"),
            Navigator {}
            div {
                class: "flex min-w-0 flex-1 flex-col",
                "inert": under_drawer.then_some("true"),
                main {
                    class: "min-h-0 flex-1 overflow-y-auto",
                    "data-motion-scroll": "",
                    Outline {}
                }
            }
            Rail {}
            DrawerBackdrop {}
            // Outside the pane, as the sidebar's drawer opens them too
            UndoToast {}
            ReadMenu {}
            CustomSnoozeSlot {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::SourceStatus,
        bench,
        domain::{Thread, ThreadId, ThreadState},
        ui::{
            navigator::{Panels, Side},
            view::Section,
        },
    };
    use claims::{assert_none, assert_ok, assert_some};
    use dioxus::core::{Mutations, NoOpMutations};
    use jiff::Timestamp;
    use rstest::rstest;
    use std::{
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
            Navigator {}
            Outline {}
        }
    }

    #[allow(non_snake_case)]
    fn StateHarness(props: HarnessProps) -> Element {
        let HarnessProps { initial, handle } = props;
        let state = use_app_state(initial);
        *handle.borrow_mut() = Some(state);
        rsx! {}
    }

    /// App state hosted in a `VirtualDom` without rendering HTML
    pub(super) struct Screen {
        vdom: VirtualDom,
        pub(super) state: AppState,
        threads: Arc<[Arc<Thread>]>,
        revision: u64,
    }

    impl Screen {
        /// As the app starts, with empty preferences loaded
        pub(super) fn start(threads: Vec<Thread>) -> Self {
            Self::start_arc(threads.into_iter().map(Arc::new).collect())
        }

        pub(super) fn start_arc(threads: Arc<[Arc<Thread>]>) -> Self {
            let handle: Rc<RefCell<Option<AppState>>> = Rc::new(RefCell::new(None));
            let mut vdom = VirtualDom::new_with_props(
                StateHarness,
                HarnessProps {
                    initial: bench_inbox(1, Arc::clone(&threads)),
                    handle: Rc::clone(&handle),
                },
            );
            vdom.rebuild_in_place();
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

        pub(super) fn after(&mut self, change: impl FnOnce(AppState)) {
            let state = self.state;
            self.vdom.in_runtime(|| change(state));
            self.vdom.render_immediate(&mut NoOpMutations);
        }

        /// Runs `change` without settling effects
        pub(super) fn in_runtime(&self, change: impl FnOnce()) {
            self.vdom.in_runtime(change);
        }

        /// Delivers `threads` as a newer inbox, as a sync does
        pub(super) fn sync(&mut self, threads: Vec<Thread>) {
            self.threads = threads.into_iter().map(Arc::new).collect();
            self.revision = self.revision.saturating_add(1);
            let inbox = bench_inbox(self.revision, Arc::clone(&self.threads));
            self.after(|state| state.receive(inbox));
        }

        pub(super) fn id(&self, title: &str) -> ThreadId {
            self.threads
                .iter()
                .find(|thread| thread.title == title)
                .unwrap_or_else(|| panic!("no fixture {title}"))
                .id
                .clone()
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

    #[rstest]
    #[case::closing_it("close")]
    #[case::searching_away("search")]
    #[case::switching_section("section")]
    #[case::toggling_unread_filter("unread_only")]
    fn unread_hold_stays_until_closed_or_list_changes(#[case] action: &str) {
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
        let mut screen = Screen::start(threads);
        let id = screen.id("Hold expiry");
        screen.after(|state| {
            state.show(Section::Unread);
            state.toggle(&id);
        });
        let thread = assert_some!(screen.threads.iter().find(|thread| thread.id == id));
        let seen = view::unread_activity(std::iter::once(&**thread), |_| true);
        screen.after(|state| state.hold_seen(&seen));

        let mut read = fixture_threads();
        mark(&mut read, false);
        screen.sync(read);
        assert!(screen.state.held.peek().contains(&id));
        assert!(
            screen
                .state
                .outline_threads
                .peek()
                .iter()
                .any(|thread| thread.id == id)
        );
        assert_eq!(screen.state.groups.peek().unread, Vec::new());

        match action {
            "close" => screen.after(|state| state.toggle(&id)),
            "search" => {
                screen.after(|state| state.set_query(Some("hold".to_owned())));
                screen.after(|state| state.set_query(None));
            }
            "section" => screen.after(|state| state.show(Section::Inbox)),
            "unread_only" => screen.after(AppState::toggle_unread_only),
            other => panic!("unexpected action {other}"),
        }
        assert!(!screen.state.held.peek().contains(&id));
    }

    #[test]
    fn navigation_guards_storage_panels_and_go_to() {
        // Before preferences load, shelf/pin/panel clicks are inert
        let handle: Rc<RefCell<Option<AppState>>> = Rc::new(RefCell::new(None));
        let threads: Arc<[Arc<Thread>]> = bench::threads().into();
        let mut vdom = VirtualDom::new_with_props(
            StateHarness,
            HarnessProps {
                initial: bench_inbox(1, Arc::clone(&threads)),
                handle: Rc::clone(&handle),
            },
        );
        vdom.rebuild_in_place();
        let raw_state = handle.borrow().expect("state initialized");
        let first_id = threads[0].id.clone();
        vdom.in_runtime(|| {
            raw_state.press_shelf(Shelf::Snoozed);
            raw_state.toggle_pin(&first_id);
            raw_state.toggle_panel(Side::Left);
        });
        assert_none!(&*raw_state.shelves.peek());
        assert_none!(&*raw_state.pins.peek());
        assert_none!(*raw_state.panels.peek());

        // PR reviews keeps its own session-only right-sidebar override
        let mut screen = Screen::start_arc(Arc::clone(&threads));
        screen.after(|state| state.show(Section::Reviews));
        assert!(!screen.in_runtime_panel(Side::Right));
        assert!(screen.in_runtime_panel(Side::Left));
        screen.after(|state| state.toggle_panel(Side::Right));
        assert!(screen.in_runtime_panel(Side::Right));
        assert_eq!(
            *screen.state.panels.peek(),
            Some(Panels {
                right: false,
                ..Panels::default()
            })
        );
        screen.after(|state| {
            state.show(Section::Inbox);
            state.toggle_panel(Side::Right);
        });
        assert!(screen.in_runtime_panel(Side::Right));
        screen.after(|state| {
            state.show(Section::Reviews);
            state.toggle_panel(Side::Right);
        });
        assert!(!screen.in_runtime_panel(Side::Right));
        screen.after(|state| state.show(Section::Inbox));
        assert!(screen.in_runtime_panel(Side::Right));

        // go_to pages settled items, selects a tab, and closes any open drawer
        let eleventh = screen
            .state
            .groups
            .peek()
            .settled
            .get(10)
            .expect("an 11th settled item")
            .id
            .clone();
        let tab = format!("tab:{eleventh}");
        screen.after(|state| {
            state.toggle_drawer(Side::Right);
            state.go_to(&eleventh, Some(tab.clone()));
        });
        assert_eq!(*screen.state.section.peek(), Section::Attention);
        assert_eq!(
            *screen.state.shelves.peek(),
            Some(HashSet::from([Shelf::Settled]))
        );
        assert_eq!(*screen.state.settled_shown.peek(), 35);
        assert_eq!(screen.state.tabs.peek().get(&eleventh), Some(&tab));
        assert_eq!(screen.active(), Some(eleventh));
        assert_none!(*screen.state.drawer.peek());
    }

    #[test]
    fn settled_keeps_its_rows_while_closing_and_opens_at_its_first_page() {
        let mut screen = Screen::start_arc(bench::threads().into());
        screen.after(|state| state.press_shelf(Shelf::Settled));
        screen.after(|mut state| state.settled_shown += navigator::SETTLED_PAGE);
        let paged = *screen.state.settled_shown.peek();

        screen.after(|state| state.press_shelf(Shelf::Settled));
        assert_eq!(*screen.state.settled_shown.peek(), paged);

        screen.after(|state| state.press_shelf(Shelf::Settled));
        assert_eq!(*screen.state.settled_shown.peek(), navigator::SETTLED_FIRST);
    }

    impl Screen {
        fn in_runtime_panel(&self, side: Side) -> bool {
            let state = self.state;
            self.vdom.in_runtime(|| state.panel_shown(side))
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

    /// A row outlives the selection, so what it marks has to follow along.
    #[cfg(feature = "server")]
    #[test]
    fn the_sidebar_marks_only_the_step_on_show() {
        let handle: Rc<RefCell<Option<AppState>>> = Rc::new(RefCell::new(None));
        let threads = fixture_threads().into_iter().map(Arc::new).collect();
        let mut vdom = VirtualDom::new_with_props(
            TestHarness,
            HarnessProps {
                initial: bench_inbox(1, threads),
                handle: Rc::clone(&handle),
            },
        );
        vdom.rebuild_in_place();
        let state = handle.borrow().expect("state initialized");
        let marks = |vdom: &VirtualDom| {
            let html = dioxus::ssr::render(vdom);
            html.matches(r#"aria-current="step""#).count()
        };
        assert_eq!(marks(&vdom), 0, "a list is on show");

        let steps = state
            .attention
            .items
            .peek()
            .iter()
            .filter_map(|item| Some(item.steps.last()?.id.clone()))
            .collect::<Vec<_>>();
        for step in steps {
            vdom.in_runtime(|| state.select_request(&step));
            vdom.render_immediate(&mut NoOpMutations);
            assert_eq!(marks(&vdom), 1, "{step}");
        }
        vdom.in_runtime(|| state.show(Section::MyPrs));
        vdom.render_immediate(&mut NoOpMutations);
        assert_eq!(marks(&vdom), 0);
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
}
