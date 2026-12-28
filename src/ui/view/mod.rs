//! What the outline shows for a thread, kept apart from the components so it
//! can be tested without rendering.

mod context;
mod feedback;
mod groups;
mod reading;
mod relations;
mod reviewers;
mod search;
mod step;
mod tabs;

pub use crate::ui::view::{
    context::{
        ContextIcon, QuickDone, action_label, context_action, context_status, context_url, key,
        place, ready_actions, repo_name, row_icons, status, status_label,
    },
    feedback::{
        ITEM_RETURNS, Phase, Replay, SNOOZE_RETURNS, Toast, Undo, WAIT_RETURNS, source_returns,
        sync_errors, sync_label,
    },
    groups::{Groups, Section, Shelf},
    reading::{
        Dwell, HandUnread, READ_DWELL_MS, after_mine, first_unread, folded_len, is_unread,
        latest_activity, mention_parts, open_review, readable_keys, review_preview, review_title,
        single_review, slack_history, starts_group, unanswered, unread_activity, unread_count,
    },
    relations::{
        KeyForm, RelationRow, can_link_added, chosen_relation, move_targets, relation_choices,
        relation_rows, thread_blocked_by,
    },
    reviewers::{Picks, ReviewerChoice, ReviewerRow, takes_usual},
    search::SearchQuery,
    step::{StartKind, next_step, start_kind},
    tabs::{
        Tab, active_tab, long_label, move_tab, order_tabs, step_tab, tab_key, tab_readable_keys,
        tabs,
    },
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bench,
        domain::{Thread, ThreadState},
        fixtures,
        ui::navigator,
    };
    use claims::{assert_ok, assert_some};
    use jiff::{Timestamp, tz::TimeZone};
    use std::{hint::black_box, sync::Arc, time::Instant};

    pub(super) fn ts(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    pub(super) fn fixture(title: &str) -> Thread {
        let threads = assert_some!(fixtures::threads(ts("2026-12-10T12:00:00Z")));
        assert_some!(threads.into_iter().find(|thread| thread.title == title))
    }

    pub(super) fn fixture_threads() -> Vec<Arc<Thread>> {
        assert_some!(fixtures::threads(ts("2026-12-10T12:00:00Z")))
            .into_iter()
            .map(Arc::new)
            .collect()
    }

    pub(super) fn with_ask(mut thread: Thread, at: Timestamp) -> Thread {
        thread.state = ThreadState::Inbox;
        if let Some(context) = thread.contexts.get_mut(2) {
            context.ask = Some(at);
        }
        thread
    }

    /// `thread` with its context at `index` unread since `since`
    pub(super) fn with_unread(mut thread: Thread, index: usize, since: &str) -> Thread {
        assert_some!(thread.contexts.get_mut(index)).unread = Some(ts(since));
        thread
    }

    #[test]
    #[ignore = "manual performance benchmark"]
    fn benchmark_ui_view_200_threads() {
        fn measure<T>(label: &str, run: impl Fn() -> T) {
            for _ in 0..20 {
                black_box(run());
            }
            let samples = (0..500)
                .map(|_| {
                    let start = Instant::now();
                    let result = run();
                    let elapsed = start.elapsed();
                    black_box(result);
                    elapsed
                })
                .collect();
            bench::print_stats(label, samples);
        }
        let threads = bench::threads();
        let now = ts("2026-12-11T10:00:00Z");
        let query = assert_some!(SearchQuery::new("retry budget"));
        assert_eq!(Groups::of(&threads).inbox.len(), 50);
        println!("BENCHMARK_UI_VIEW_200_THREADS threads=200 inbox=50");
        measure("groups_of_200_ms", || Groups::of(&threads));
        measure("row_prep_50_ms", || {
            for thread in threads.iter().take(50) {
                black_box(key(thread));
                black_box(row_icons(thread));
                black_box(next_step(thread, now, &TimeZone::UTC));
                black_box(tabs(thread));
            }
        });
        measure("search_200_ms", || {
            threads
                .iter()
                .filter(|thread| query.matches(thread))
                .count()
        });
        measure("recent_activity_200_ms", || {
            navigator::recent_activity(&threads)
        });
    }
}
