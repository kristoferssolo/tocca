//! What the outline shows for a thread, kept apart from the components so it
//! can be tested without rendering.

mod context;
mod feedback;
mod groups;
mod reading;
mod relations;
mod search;
mod step;
mod tabs;
#[cfg(test)]
mod tests;

pub use crate::ui::view::{
    context::{
        ContextIcon, QuickDone, action_label, context_action, context_url, key, place, repo_name,
        row_icons, status, status_label,
    },
    feedback::{
        ITEM_RETURNS, Phase, Replay, SNOOZE_RETURNS, Toast, Undo, WAIT_RETURNS, source_returns,
        sync_errors, sync_label,
    },
    groups::{Groups, Section, Shelf},
    reading::{
        Dwell, HandUnread, READ_DWELL_MS, first_unread, folded_len, is_unread, latest_activity,
        mention_parts, open_review, readable_keys, review_preview, review_title, single_review,
        slack_history, starts_group, unanswered, unread_activity, unread_count,
    },
    relations::{
        LinkForm, MoveTarget, RelationChoice, RelationRow, TicketForm, can_link_added,
        move_targets, relation_choices, relation_rows, thread_blocked_by,
    },
    search::SearchQuery,
    step::{StartKind, next_step, start_kind},
    tabs::{Tab, active_tab, move_tab, order_tabs, step_tab, tabs},
};
