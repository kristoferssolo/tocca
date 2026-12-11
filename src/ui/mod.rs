//! The main screen: a sidebar of threads and the selected thread's contexts.

// `#[component]` derives `Props`, which emits an empty enum for every
// component and trips this lint.
#![allow(clippy::empty_enums)]

mod badge;
mod icons;
mod sidebar;
mod thread_panel;
mod time;
mod title_bar;
mod view;

use crate::{
    api::{self, Inbox, StandupDraft},
    domain::{Action, NoteId, Thread, ThreadId, ThreadState},
    ui::{
        sidebar::Sidebar,
        thread_panel::ThreadPanel,
        title_bar::TitleBar,
        view::{History, Phase, Replay, Toast, TodoSeen},
    },
};
use dioxus::{core::spawn_forever, prelude::*};
use jiff::{Timestamp, tz::TimeZone};
use std::{cell::RefCell, future::Future, rc::Rc, sync::Arc};

const FAVICON: Asset = asset!("/assets/favicon.ico");
const TAILWIND_CSS: Asset = asset!("/assets/tailwind.css");
const SIDEBAR_MOTION_JS: Asset = asset!("/assets/sidebar-motion.js");
const TOOLTIP_JS: Asset = asset!("/assets/tooltip.js");
const THREAD_SCROLL_JS: Asset = asset!("/assets/thread-scroll.js");

/// Where the webview keeps [`TodoSeen`], so it lasts across restarts.
const LOAD_TODO_SEEN_SCRIPT: &str =
    "return JSON.parse(localStorage.getItem('tocca.todo-seen') ?? 'null');";
const SAVE_TODO_SEEN_SCRIPT: &str =
    "localStorage.setItem('tocca.todo-seen', JSON.stringify(await dioxus.recv())); return true;";

/// Waits as long as the Undo toast stays up. A webview timer works on every
/// renderer, where a Rust timer would need a runtime per platform.
const TOAST_TIMER_SCRIPT: &str =
    "await new Promise((done) => setTimeout(done, 4000)); return true;";

#[component]
pub fn App() -> Element {
    let inbox = use_resource(api::inbox);
    rsx! {
        document::Link { rel: "icon", href: FAVICON }
        document::Stylesheet { href: TAILWIND_CSS }
        document::Script { src: SIDEBAR_MOTION_JS }
        document::Script { src: TOOLTIP_JS }
        document::Script { src: THREAD_SCROLL_JS }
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

/// What the thread panel shows instead of a thread while a standup is open
#[derive(Debug, Clone, PartialEq, Eq)]
enum Standup {
    Closed,
    Drafting,
    Ready(StandupDraft),
}

/// State shared by the sidebar and the thread panel. The server owns the
/// threads; every change goes through a server function and comes back as a
/// newer [`Inbox`].
///
/// Requests run on the root scope so that a row disappearing mid-request does
/// not cancel the change it asked for.
#[derive(Clone, Copy)]
struct AppState {
    inbox: Signal<Inbox>,
    /// `None` shows an empty panel whose composer starts a new note thread.
    selected: Signal<Option<ThreadId>>,
    /// The last failed request, cleared by the next one that succeeds
    notice: Signal<Option<String>>,
    /// A refresh the user asked for is running
    syncing: Signal<bool>,
    /// The action whose request is running
    pending_action: Signal<Option<Action>>,
    standup: Signal<Standup>,
    toast: Signal<Toast>,
    sidebar_open: Signal<bool>,
    /// Threads selected before and after this one, for Back and Forward
    history: Signal<History>,
    /// `None` until it loads from the webview's storage
    todo_seen: Signal<Option<TodoSeen>>,
}

impl AppState {
    fn select(mut self, id: Option<ThreadId>) {
        let from = self.selected.peek().clone();
        self.history.write().visit(from, id.as_ref());
        self.selected.set(id);
        self.standup.set(Standup::Closed);
    }

    /// Clears the Todo count, and forgets opened threads that left `todo`.
    fn open_todo(mut self, todo: &[ThreadId]) {
        if let Some(seen) = self.todo_seen.write().as_mut() {
            seen.open_section(Timestamp::now());
            seen.keep_only(todo);
        }
        self.save_todo_seen();
    }

    /// Clears one Todo thread's dot.
    fn open_todo_thread(mut self, thread: &Thread) {
        if let Some(seen) = self.todo_seen.write().as_mut() {
            seen.open_thread(thread);
        }
        self.save_todo_seen();
    }

    fn save_todo_seen(self) {
        let Some(seen) = self.todo_seen.peek().clone() else {
            return;
        };
        spawn_forever(async move {
            let eval = document::eval(SAVE_TODO_SEEN_SCRIPT);
            let _ = eval.send(seen);
            let _ = eval.join::<bool>().await;
        });
    }

    fn go_back(self) {
        self.step(true);
    }

    fn go_forward(self) {
        self.step(false);
    }

    /// Selects the previous or next thread in the history that still exists.
    fn step(mut self, back: bool) {
        let current = self.selected.peek().clone();
        let inbox = self.inbox.peek();
        let exists = |id: &ThreadId| inbox.threads.iter().any(|thread| &thread.id == id);
        let mut history = self.history.write();
        let target = if back {
            history.back(current, exists)
        } else {
            history.forward(current, exists)
        };
        drop((history, inbox));
        if let Some(id) = target {
            self.selected.set(Some(id));
            self.standup.set(Standup::Closed);
        }
    }

    fn selected_thread(self) -> Option<Arc<Thread>> {
        let selected = self.selected.read();
        let id = selected.as_ref()?;
        self.inbox
            .read()
            .threads
            .iter()
            .find(|thread| &thread.id == id)
            .map(Arc::clone)
    }

    /// Shows `inbox` only when its revision is strictly newer than the current one
    fn receive(mut self, inbox: Inbox) {
        if inbox.revision > self.inbox.peek().revision {
            self.inbox.set(inbox);
        }
    }

    fn fail(mut self, error: &ServerFnError) {
        self.notice.set(Some(error_message(error)));
    }

    fn finish(mut self, result: Result<Inbox, ServerFnError>) -> bool {
        match result {
            Ok(inbox) => {
                self.notice.set(None);
                self.receive(inbox);
                true
            }
            Err(error) => {
                self.fail(&error);
                false
            }
        }
    }

    fn request(self, request: impl Future<Output = Result<Inbox, ServerFnError>> + 'static) {
        spawn_forever(async move {
            self.finish(request.await);
        });
    }

    fn refresh(mut self) {
        if self.syncing.replace(true) {
            return;
        }
        spawn_forever(async move {
            self.finish(api::refresh().await);
            self.syncing.set(false);
        });
    }

    fn snooze(mut self, id: ThreadId) {
        match time::snooze_until(Timestamp::now(), &TimeZone::system()) {
            Ok(until) => {
                self.mark(
                    api::snooze(id.clone(), until),
                    id,
                    "Snoozed until tomorrow".to_owned(),
                );
            }
            Err(error) => self.notice.set(Some(format!("Could not snooze: {error}"))),
        }
    }

    fn settle(self, id: ThreadId) {
        let title = self
            .inbox
            .peek()
            .threads
            .iter()
            .find(|thread| thread.id == id)
            .map_or_else(|| "thread".to_owned(), |thread| thread.title.clone());
        self.mark(api::settle(id.clone()), id, format!("Settled {title}"));
    }

    /// Runs a snooze or settle request and offers Undo once it succeeds.
    fn mark(
        mut self,
        request: impl Future<Output = Result<Inbox, ServerFnError>> + 'static,
        id: ThreadId,
        text: String,
    ) {
        spawn_forever(async move {
            if !self.finish(request.await) {
                return;
            }
            let serial = self.toast.write().show(text, id);
            let _ = document::eval(TOAST_TIMER_SCRIPT).join::<bool>().await;
            self.toast.write().expire(serial);
        });
    }

    /// Returns the thread behind the Undo toast to the inbox.
    fn undo(mut self) {
        let thread = self.toast.write().undo();
        if let Some(id) = thread {
            self.reopen(id);
        }
    }

    fn reopen(self, id: ThreadId) {
        self.request(api::clear_mark(id));
    }

    fn perform(mut self, action: Action) {
        if self.pending_action.peek().is_some() {
            return;
        }
        self.pending_action.set(Some(action.clone()));
        spawn_forever(async move {
            self.finish(api::perform_action(action).await);
            self.pending_action.set(None);
        });
    }

    fn edit_note(self, id: NoteId, text: String) {
        self.request(api::edit_note(id, text));
    }

    fn delete_note(self, id: NoteId) {
        self.request(api::delete_note(id));
    }

    /// Attaches a note to `thread`, or starts a new thread with it and
    /// selects that thread. `restore` gets the text back if saving fails.
    fn add_note(
        self,
        thread: Option<ThreadId>,
        text: String,
        restore: impl FnOnce(String) + 'static,
    ) {
        spawn_forever(async move {
            match api::add_note(thread.clone(), text.clone()).await {
                Ok(added) => {
                    self.finish(Ok(added.inbox));
                    if thread.is_none() {
                        self.select(Some(ThreadId::for_note(&added.note.id)));
                    }
                }
                Err(error) => {
                    self.fail(&error);
                    restore(text);
                }
            }
        });
    }

    fn draft_standup(mut self) {
        if *self.standup.peek() == Standup::Drafting {
            return;
        }
        self.standup.set(Standup::Drafting);
        spawn_forever(async move {
            let result = api::draft_standup().await;
            // Selecting a thread closes the panel; a late draft stays closed.
            if *self.standup.peek() != Standup::Drafting {
                return;
            }
            match result {
                Ok(draft) => {
                    self.notice.set(None);
                    self.standup.set(Standup::Ready(draft));
                }
                Err(error) => {
                    self.fail(&error);
                    self.standup.set(Standup::Closed);
                }
            }
        });
    }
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

#[component]
fn Shell(inbox: Inbox) -> Element {
    let selected = use_signal(|| {
        inbox
            .threads
            .iter()
            .filter(|thread| thread.state == ThreadState::Inbox)
            .max_by_key(|thread| thread.updated_at)
            .map(|thread| thread.id.clone())
    });
    let inbox = use_signal(|| inbox);
    let notice = use_signal(|| None);
    let syncing = use_signal(|| false);
    let pending_action = use_signal(|| None);
    let standup = use_signal(|| Standup::Closed);
    let toast = use_signal(Toast::default);
    let sidebar_open = use_signal(|| true);
    let history = use_signal(History::default);
    let todo_seen = use_signal(|| None);
    let state = use_context_provider(|| AppState {
        inbox,
        selected,
        notice,
        syncing,
        pending_action,
        standup,
        toast,
        sidebar_open,
        history,
        todo_seen,
    });
    // The first launch counts what is already in Todo as seen.
    use_future(move || async move {
        let stored = document::eval(LOAD_TODO_SEEN_SCRIPT)
            .join::<Option<TodoSeen>>()
            .await
            .ok()
            .flatten();
        let first_launch = stored.is_none();
        let mut todo_seen = state.todo_seen;
        todo_seen.set(Some(
            stored.unwrap_or_else(|| TodoSeen::new(Timestamp::now())),
        ));
        if first_launch {
            state.save_todo_seen();
        }
    });
    // Live updates: in-process desktop waits directly on the sync service
    // watch channel with no 25-second timeout; remote clients long-poll.
    use_future(move || async move {
        #[cfg(feature = "server")]
        {
            let backend = crate::backend::shared().await;
            loop {
                let since = state.inbox.peek().revision;
                let Some(inbox) = backend.wait_for_next_change(since).await else {
                    break;
                };
                state.receive(inbox);
            }
        }
        #[cfg(not(feature = "server"))]
        loop {
            let since = state.inbox.peek().revision;
            match api::wait_for_change(since).await {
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
            TitleBar {}
            div { class: "flex min-h-0 flex-1",
                if (state.sidebar_open)() {
                    Sidebar {}
                }
                ThreadPanel {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::SourceStatus,
        domain::{
            Checks, Context, Message, Person, PrRole, PrState, PullRequest, ReviewDecision,
            Staging, StatusCategory, ThreadContext, Ticket, TicketKey, Turn,
        },
    };
    use claims::assert_ok;
    use dioxus::core::Mutations;
    use std::{
        cell::RefCell,
        rc::Rc,
        time::{Duration, Instant},
    };

    fn bench_threads(title_suffix: &str) -> Vec<Arc<Thread>> {
        let now: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
        (1_u32..=200)
            .map(|idx| {
                let key = TicketKey::parse(&format!("OPS-{idx}")).expect("valid key");
                let at = assert_ok!(Timestamp::from_second(
                    now.as_second()
                        .saturating_sub(i64::from(idx).saturating_mul(60))
                ));
                let state = match idx % 4 {
                    0 => ThreadState::Inbox,
                    1 => ThreadState::Waiting,
                    2 => ThreadState::Snoozed {
                        until: assert_ok!(Timestamp::from_second(
                            now.as_second()
                                .saturating_add(i64::from(idx).saturating_mul(60))
                        )),
                    },
                    _ => ThreadState::Settled { at },
                };
                let title = if idx == 4 {
                    format!("Harden background sync retry queue {title_suffix} #{idx}")
                } else {
                    format!("Harden background sync retry queue #{idx}")
                };
                Arc::new(Thread {
                    id: ThreadId::for_ticket(&key),
                    title,
                    project: Some("backend-service".to_owned()),
                    contexts: vec![
                        ThreadContext {
                            context: Context::Ticket(Ticket {
                                key: key.clone(),
                                summary: format!("Summary #{idx}"),
                                status: "In Progress".to_owned(),
                                category: StatusCategory::InProgress,
                                url: format!("https://jira.example.test/browse/OPS-{idx}"),
                                updated_at: at,
                                discussion: crate::domain::Discussion::default(),
                            }),
                            turn: Turn::Mine,
                        },
                        ThreadContext {
                            context: Context::PullRequest(PullRequest {
                                repo: "acme/backend-service".to_owned(),
                                number: u64::from(idx),
                                title: format!("OPS-{idx}: Fix retry"),
                                url: format!(
                                    "https://github.example.test/acme/backend-service/pull/{idx}"
                                ),
                                author: Person {
                                    id: format!("dev-{idx}"),
                                    name: format!("Developer {idx}"),
                                },
                                role: PrRole::Author,
                                state: PrState::Open,
                                checks: Checks::Passing,
                                review: ReviewDecision::Pending,
                                unanswered: vec![Message {
                                    author: Person {
                                        id: "rev-1".to_owned(),
                                        name: "Reviewer".to_owned(),
                                    },
                                    from_me: false,
                                    text: "Looks good, one question on retry budget.".to_owned(),
                                    at,
                                    url: None,
                                }],
                                ticket: Some(key.clone()),
                                updated_at: at,
                                merged_at: None,
                                staging: Staging::Untracked,
                            }),
                            turn: Turn::Mine,
                        },
                    ],
                    state,
                    actions: vec![Action::TransitionTicket {
                        key,
                        to_status: "In review".to_owned(),
                    }],
                    automatic: Vec::new(),
                    updated_at: at,
                })
            })
            .collect()
    }

    fn bench_inbox(revision: u64, threads: Arc<[Arc<Thread>]>) -> Inbox {
        let now: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
        Inbox {
            revision,
            threads,
            sources: vec![SourceStatus {
                name: "Jira".to_owned(),
                configured: true,
                last_synced_at: Some(now),
                last_error: None,
            }],
            setup: Vec::new(),
            fixtures: false,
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
        let selected = use_signal(|| {
            initial
                .threads
                .iter()
                .find(|t| t.state == ThreadState::Inbox)
                .map(|t| t.id.clone())
        });
        let inbox = use_signal(|| initial);
        let notice = use_signal(|| None);
        let syncing = use_signal(|| false);
        let pending_action = use_signal(|| None);
        let standup = use_signal(|| Standup::Closed);
        let toast = use_signal(Toast::default);
        let sidebar_open = use_signal(|| true);
        let history = use_signal(History::default);
        let todo_seen = use_signal(|| None);
        let state = use_context_provider(|| AppState {
            inbox,
            selected,
            notice,
            syncing,
            pending_action,
            standup,
            toast,
            sidebar_open,
            history,
            todo_seen,
        });
        *handle.borrow_mut() = Some(state);
        rsx! {
            div {
                Sidebar {}
                ThreadPanel {}
            }
        }
    }

    #[test]
    fn receive_ignores_same_or_older_revisions_and_updates_newer() {
        let handle: Rc<RefCell<Option<AppState>>> = Rc::new(RefCell::new(None));
        let base_threads: Arc<[Arc<Thread>]> = bench_threads("v1").into();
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
        let base_threads: Arc<[Arc<Thread>]> = bench_threads("v1").into();
        let initial = bench_inbox(1, Arc::clone(&base_threads));
        let id_a = initial
            .threads
            .iter()
            .find(|t| t.state == ThreadState::Inbox)
            .expect("inbox thread a")
            .id
            .clone();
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

        // 1. Selection switch between two inbox threads
        let mut select_times = Vec::with_capacity(ITERATIONS);
        let mut select_edits = 0_usize;
        for step in 0..ITERATIONS {
            let target = if step.is_multiple_of(2) {
                id_b.clone()
            } else {
                id_a.clone()
            };
            let t = Instant::now();
            vdom.in_runtime(|| state.select(Some(target)));
            let mut m = Mutations::default();
            vdom.render_immediate(&mut m);
            select_times.push(t.elapsed());
            select_edits = m.edits.len();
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

        // 3. Updating a non-selected thread (id OPS-4 while OPS-8 is selected)
        vdom.in_runtime(|| state.select(Some(id_b.clone())));
        vdom.render_immediate(&mut Mutations::default());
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
        print("select_switch_ms", select_times, select_edits);
        print("same_revision_receive_ms", same_rev_times, same_rev_edits);
        print(
            "unrelated_thread_update_ms",
            unrelated_update_times,
            unrelated_edits,
        );
    }
}
