//! Side tabs of an expanded work item: labeling, ordering, and selection.

use crate::{
    domain::{Context, PullRequest, SlackThread, Thread, ThreadContext, Turn, pull_request_url},
    mrkdwn,
    ui::view::{
        context::{ContextIcon, QuickDone, channel_label, context_action, repo_name},
        reading::open_review,
        relations::blocked_by,
    },
};
use std::fmt::Write;

/// One tab of an expanded work item: a ticket, a pull request, a Slack
/// conversation, or all of the item's notes together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    /// Stable across syncs, so a chosen tab survives them: the context key,
    /// or `notes`.
    pub key: String,
    pub label: String,
    pub icon: ContextIcon,
    /// The label in full, for a tooltip when the label is shortened.
    pub title: String,
    /// Nothing is left to do in it.
    pub done: bool,
    /// Someone else wrote in it since the user last read it, or the user
    /// marked it unread.
    pub unread: bool,
    /// Its ticket waits on another that is not done, as [`blocked_by`] says.
    pub blocked: Option<String>,
    /// The quick Done button beside the tab; `None` for notes, which have
    /// no status.
    pub quick_done: Option<QuickDone>,
    /// Indexes into the thread's contexts.
    pub contexts: Vec<usize>,
}

const NOTES_TAB: &str = "notes";

/// The readable context keys for a tab with `key`: none for notes.
#[must_use]
pub fn tab_readable_keys(key: &str) -> Vec<String> {
    if key == NOTES_TAB {
        Vec::new()
    } else {
        vec![key.to_owned()]
    }
}

/// The key of the tab showing the context with `context_key`: notes share one
#[must_use]
pub fn tab_key(thread: &Thread, context_key: String) -> String {
    let is_note = thread
        .contexts
        .iter()
        .map(|entry| &entry.context)
        .any(|context| matches!(context, Context::Note(_)) && context.key() == context_key);
    if is_note {
        NOTES_TAB.to_owned()
    } else {
        context_key
    }
}

impl Tab {
    /// The keys of its contexts that can be read or unread: none for notes
    #[must_use]
    pub fn readable_keys(&self) -> Vec<String> {
        tab_readable_keys(&self.key)
    }
}

/// The tabs of an expanded work item: the ticket first, then thread order.
/// Tabs that would share a label name their repository, channel, or ticket
/// instead. Slack threads in one channel go by the pull requests they link
/// to, or else by how they start, with the channel in their title, and get a
/// number when that is shared too.
#[must_use]
pub fn tabs(thread: &Thread) -> Vec<Tab> {
    let mut tabs: Vec<Tab> = Vec::with_capacity(thread.contexts.len());
    for (
        index,
        ThreadContext {
            context,
            turn,
            manual,
            unread,
            ..
        },
    ) in thread.contexts.iter().enumerate()
    {
        if matches!(context, Context::Note(_))
            && let Some(notes) = tabs.iter_mut().find(|tab| tab.key == NOTES_TAB)
        {
            notes.contexts.push(index);
            "Notes".clone_into(&mut notes.label);
            "Notes".clone_into(&mut notes.title);
            continue;
        }
        let (key, label) = match context {
            Context::Ticket(_) => (context.key(), "Jira".to_owned()),
            Context::PullRequest(pr) => (context.key(), format!("#{}", pr.number)),
            Context::Slack(_) => (context.key(), "Slack".to_owned()),
            Context::Note(_) => (NOTES_TAB.to_owned(), "Note".to_owned()),
        };
        tabs.push(Tab {
            key,
            title: label.clone(),
            label,
            icon: ContextIcon::for_context(context),
            done: *turn == Turn::Done && !matches!(context, Context::Note(_)),
            unread: unread.is_some(),
            blocked: match context {
                Context::Ticket(ticket) => blocked_by([ticket]),
                _ => None,
            },
            quick_done: (!matches!(context, Context::Note(_)))
                .then(|| QuickDone::new(*manual, *turn == Turn::Done)),
            contexts: vec![index],
        });
    }
    if tabs.len() <= 1 {
        return tabs;
    }
    let first_context = |tab: &Tab| {
        tab.contexts
            .first()
            .and_then(|&index| thread.contexts.get(index))
            .map(|context| &context.context)
    };
    relabel_shared(&mut tabs, |tab| {
        let label = long_label(first_context(tab)?);
        Some((label.clone(), label))
    });
    let mut linked: Option<Vec<(&str, u64)>> = None;
    relabel_shared(&mut tabs, |tab| match first_context(tab)? {
        Context::Slack(slack) => {
            let linked = linked.get_or_insert_with(|| linked_pull_requests(thread));
            let numbers = slack_pull_requests(slack, linked);
            let detail = if numbers.is_empty() {
                opening(slack)?
            } else {
                format!("PR {numbers}")
            };
            Some((detail.clone(), format!("{} · {detail}", tab.label)))
        }
        _ => None,
    });
    number_shared(&mut tabs);
    let has_out_of_order_ticket = tabs
        .iter()
        .skip_while(|tab| tab.icon == ContextIcon::Ticket)
        .any(|tab| tab.icon == ContextIcon::Ticket);
    if has_out_of_order_ticket {
        tabs.sort_by_key(|tab| tab.icon != ContextIcon::Ticket);
    }
    tabs
}

fn has_duplicate_labels(tabs: &[Tab]) -> bool {
    for (index, tab) in tabs.iter().enumerate() {
        if tabs
            .get(index.saturating_add(1)..)
            .is_some_and(|rest| rest.iter().any(|other| other.label == tab.label))
        {
            return true;
        }
    }
    false
}

/// Numbers the second and later tabs of each label that is still shared,
/// such as `Release notes (2)`.
fn number_shared(tabs: &mut [Tab]) {
    if !has_duplicate_labels(tabs) {
        return;
    }
    let labels = tabs.iter().map(|tab| tab.label.clone()).collect::<Vec<_>>();
    for (index, tab) in tabs.iter_mut().enumerate() {
        let before = labels
            .iter()
            .take(index)
            .filter(|label| **label == tab.label)
            .count();
        if before > 0 {
            let number = before.saturating_add(1);
            tab.label = format!("{} ({number})", tab.label);
            tab.title = format!("{} ({number})", tab.title);
        }
    }
}

/// Renames each tab whose label another tab shares to the `(label, title)`
/// that `rename` gives.
fn relabel_shared(tabs: &mut [Tab], mut rename: impl FnMut(&Tab) -> Option<(String, String)>) {
    if !has_duplicate_labels(tabs) {
        return;
    }
    let labels = tabs.iter().map(|tab| tab.label.clone()).collect::<Vec<_>>();
    for tab in tabs.iter_mut() {
        if labels.iter().filter(|label| **label == tab.label).count() < 2 {
            continue;
        }
        if let Some((label, title)) = rename(tab) {
            tab.label = label;
            tab.title = title;
        }
    }
}

/// `(repo, number)` of the thread's pull requests
fn linked_pull_requests(thread: &Thread) -> Vec<(&str, u64)> {
    thread
        .contexts
        .iter()
        .filter_map(|context| match &context.context {
            Context::PullRequest(pr) => Some((pr.repo.as_str(), pr.number)),
            _ => None,
        })
        .collect()
}

/// The numbers of the pull requests a Slack thread links to, those of
/// `linked` first and only them when there are any, such as `515, 122`.
fn slack_pull_requests(slack: &SlackThread, linked: &[(&str, u64)]) -> String {
    let mut found: Vec<(&str, u64)> = Vec::new();
    for message in &slack.messages {
        for word in message.text.split(['<', '>', '|', ' ', '\n', '(', ')']) {
            if let Some((repo, number)) = pull_request_url(word)
                && !found.contains(&(repo, number))
            {
                found.push((repo, number));
            }
        }
    }
    let any_linked = found.iter().any(|entry| linked.contains(entry));
    let mut out = String::new();
    for (repo, number) in found {
        if any_linked && !linked.contains(&(repo, number)) {
            continue;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        let _ = write!(out, "{number}");
    }
    out
}

/// How a Slack thread starts, cut to a few words
fn opening(slack: &SlackThread) -> Option<String> {
    const OPENING_CHARS: usize = 24;
    let text = mrkdwn::plain(&slack.messages.first()?.text);
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let Some((cut, _)) = text.char_indices().nth(OPENING_CHARS) else {
        return Some(text.to_owned());
    };
    let prefix = text.get(..cut).unwrap_or(text).trim_end();
    Some(format!("{prefix}…"))
}

/// `tabs` in the user's saved order: tabs it names first, in its order, then
/// the others as they come.
#[must_use]
pub fn order_tabs(mut tabs: Vec<Tab>, saved: Option<&[String]>) -> Vec<Tab> {
    let Some(saved) = saved else {
        return tabs;
    };
    tabs.sort_by_key(|tab| {
        saved
            .iter()
            .position(|key| *key == tab.key)
            .unwrap_or(usize::MAX)
    });
    tabs
}

/// The order to save after dragging the tab `key` of `shown` onto `target`,
/// or to the end for `None`. It takes the target's place, so the target and
/// the tabs between them shift one place toward where it came from. Saved
/// keys of tabs not shown now stay after the shown ones, so a tab that comes
/// back keeps its place among them.
#[must_use]
pub fn move_tab(
    shown: &[String],
    saved: Option<&[String]>,
    key: &str,
    target: Option<&str>,
) -> Vec<String> {
    let mut order = shown
        .iter()
        .filter(|shown| *shown != key)
        .cloned()
        .collect::<Vec<_>>();
    let from = shown.iter().position(|shown| shown == key);
    let at = target
        .and_then(|target| shown.iter().position(|shown| shown == target))
        .map_or(order.len(), |to| match from {
            Some(from) if from < to => to,
            _ => to.min(order.len()),
        });
    order.insert(at, key.to_owned());
    for kept in saved.unwrap_or_default() {
        if !order.contains(kept) {
            order.push(kept.clone());
        }
    }
    order
}

/// The order to save after moving the tab `key` of `shown` one place
/// toward the start (`back`) or the end. It stays put at either end.
#[must_use]
pub fn step_tab(shown: &[String], saved: Option<&[String]>, key: &str, back: bool) -> Vec<String> {
    let mut order = shown.to_vec();
    if let Some(index) = order.iter().position(|shown| shown == key) {
        let other = if back {
            index.checked_sub(1)
        } else {
            index.checked_add(1).filter(|&after| after < order.len())
        };
        if let Some(other) = other {
            order.swap(index, other);
        }
    }
    for kept in saved.unwrap_or_default() {
        if !order.contains(kept) {
            order.push(kept.clone());
        }
    }
    order
}

/// Where a context lives, in a few words: a ticket key, `repo#12`, or a
/// channel.
pub fn long_label(context: &Context) -> String {
    match context {
        Context::Ticket(ticket) => ticket.key.to_string(),
        Context::PullRequest(pr) => format!("{}#{}", repo_name(&pr.repo), pr.number),
        Context::Slack(slack) => channel_label(slack),
        Context::Note(_) => "Notes".to_owned(),
    }
}

/// The tab an expanded item shows: the one the user chose, while it still
/// exists. PR reviews prefers a review still to give, then the most actionable
/// tab.
#[must_use]
pub fn active_tab(thread: &Thread, tabs: &[Tab], chosen: Option<&str>, reviews: bool) -> usize {
    if let Some(index) = chosen.and_then(|key| tabs.iter().position(|tab| tab.key == key)) {
        return index;
    }
    let rank = |index: &usize| {
        let context = thread.contexts.get(*index)?;
        let priority = if context_action(&context.context, &thread.actions).is_some() {
            0_u8
        } else {
            match context.turn {
                Turn::Mine => 1,
                Turn::New => 2,
                Turn::Theirs => 3,
                Turn::Done => 4,
            }
        };
        let awaits_review = open_review(context).is_some_and(PullRequest::awaits_my_review);
        Some((reviews && !awaits_review, priority))
    };
    tabs.iter()
        .enumerate()
        .min_by_key(|(_, tab)| {
            tab.contexts
                .iter()
                .filter_map(rank)
                .min()
                .unwrap_or((true, u8::MAX))
        })
        .map_or(0, |(index, _)| index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{ContextStatus, NoteId},
        ui::view::{
            reading::{is_unread, readable_keys},
            tests::{fixture, with_unread},
        },
    };
    use claims::assert_some;
    use rstest::rstest;

    #[test]
    fn tabs_give_each_context_one_and_share_one_for_notes() {
        let mut thread = fixture("Payment holds API");
        let tab_labels = |thread: &Thread| -> Vec<String> {
            tabs(thread).into_iter().map(|tab| tab.label).collect()
        };
        assert_eq!(tab_labels(&thread), ["Jira", "#214", "Slack", "Note"]);

        let mut note = assert_some!(thread.contexts.last()).clone();
        if let Context::Note(text) = &mut note.context {
            text.id = NoteId("n-second".to_owned());
        }
        let mut other_pr = assert_some!(thread.contexts.get(1)).clone();
        if let Context::PullRequest(pr) = &mut other_pr.context {
            pr.repo = "acme/portal-web".to_owned();
        }
        thread.contexts.extend([note, other_pr]);
        let all = tabs(&thread);
        assert_eq!(
            tab_labels(&thread),
            ["Jira", "ledger-api#214", "Slack", "Notes", "portal-web#214"]
        );
        let notes = assert_some!(all.get(3));
        assert_eq!(notes.contexts, [3, 4]);
        for entry in &thread.contexts {
            let key = tab_key(&thread, entry.context.key());
            assert!(all.iter().any(|tab| tab.key == key), "{key}");
        }
    }

    #[test]
    fn tabs_offer_quick_done_for_contexts_with_a_status_only() {
        let mut thread = fixture("Payment holds API");
        let pr = assert_some!(thread.contexts.get_mut(1));
        pr.manual = Some(ContextStatus::Done);
        pr.turn = Turn::Done;
        let quick = tabs(&thread)
            .into_iter()
            .map(|tab| tab.quick_done)
            .collect::<Vec<_>>();
        assert_eq!(
            quick,
            [
                Some(QuickDone::Mark),
                Some(QuickDone::Unmark),
                Some(QuickDone::Mark),
                None
            ]
        );
    }

    /// "Payment holds API" with its Slack thread first and two more threads
    /// in its channel: one linking the item's pull request and another, and
    /// one linking nothing.
    fn crowded_channel() -> Thread {
        let mut thread = fixture("Payment holds API");
        let slack_at = assert_some!(
            thread
                .contexts
                .iter()
                .position(|context| { matches!(context.context, Context::Slack(_)) })
        );
        let original = thread.contexts.remove(slack_at);
        let with_text = |thread_ts: &str, text: &str| {
            let mut context = original.clone();
            if let Context::Slack(slack) = &mut context.context {
                thread_ts.clone_into(&mut slack.thread_ts);
                if let Some(first) = slack.messages.first_mut() {
                    text.clone_into(&mut first.text);
                }
            }
            context
        };
        let linking = with_text(
            "2.0",
            "Please review <https://github.com/brightmoor/portal-web/pull/122|portal-web#122> \
             and https://github.com/brightmoor/ledger-api/pull/214",
        );
        let unlinked = with_text("3.0", "Holds land with ORB-2108 later than planned");
        thread.contexts.insert(0, original);
        thread.contexts.extend([linking, unlinked]);
        thread
    }

    #[test]
    fn tabs_put_the_ticket_first_and_tell_threads_in_one_channel_apart() {
        let all = tabs(&crowded_channel());
        assert_eq!(
            assert_some!(all.last()).title,
            "#proj-payments · Holds land with ORB-2108… (2)"
        );
        let labels = all.into_iter().map(|tab| tab.label).collect::<Vec<_>>();
        assert_eq!(
            labels,
            [
                "Jira",
                "Holds land with ORB-2108…",
                "#214",
                "Note",
                "PR 214",
                "Holds land with ORB-2108… (2)",
            ]
        );
    }

    #[test]
    fn linked_numbers_fall_back_to_every_pull_request_a_thread_names() {
        let mut thread = crowded_channel();
        thread
            .contexts
            .retain(|context| !matches!(context.context, Context::PullRequest(_)));
        let labels = tabs(&thread)
            .into_iter()
            .map(|tab| tab.label)
            .collect::<Vec<_>>();
        assert!(labels.contains(&"PR 122, 214".to_owned()), "{labels:?}");
    }

    fn keys(tabs: &[Tab]) -> Vec<&str> {
        tabs.iter().map(|tab| tab.key.as_str()).collect()
    }

    fn owned(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|&key| key.to_owned()).collect()
    }

    #[test]
    fn a_saved_order_holds_while_tabs_come_and_go() {
        let thread = fixture("Payment holds API");
        let default = tabs(&thread);
        let [jira, pr, slack, notes] = keys(&default)[..] else {
            panic!("expected four tabs: {default:?}");
        };

        let saved = move_tab(&owned(&keys(&default)), None, slack, Some(jira));
        assert_eq!(saved, [slack, jira, pr, notes]);
        assert_eq!(
            keys(&order_tabs(default.clone(), Some(&saved))),
            [slack, jira, pr, notes]
        );

        // The pull request leaves: the others keep their order and its place
        // is remembered for when it comes back.
        let without_pr = default
            .iter()
            .filter(|tab| tab.key != pr)
            .cloned()
            .collect::<Vec<_>>();
        let shown = order_tabs(without_pr, Some(&saved));
        assert_eq!(keys(&shown), [slack, jira, notes]);
        let saved = step_tab(&owned(&keys(&shown)), Some(&saved), notes, true);
        assert_eq!(saved, [slack, notes, jira, pr]);

        // A new tab goes after the ones the user placed
        let mut added = default.clone();
        let mut extra = assert_some!(added.first()).clone();
        "slack:C9/9.0".clone_into(&mut extra.key);
        added.push(extra);
        assert_eq!(
            keys(&order_tabs(added, Some(&saved))),
            [slack, notes, jira, pr, "slack:C9/9.0"]
        );
    }

    #[rstest]
    #[case::down_one(0, Some(1), [1, 0, 2])]
    #[case::up_one(2, Some(1), [0, 2, 1])]
    #[case::onto_itself(1, Some(1), [0, 1, 2])]
    #[case::to_the_end(0, None, [1, 2, 0])]
    fn a_dragged_tab_takes_the_place_of_the_one_under_it(
        #[case] moved: usize,
        #[case] target: Option<usize>,
        #[case] expected: [usize; 3],
    ) {
        let shown = owned(&["a", "b", "c"]);
        let key = assert_some!(shown.get(moved));
        let target = target.map(|index| assert_some!(shown.get(index)).as_str());
        let expected = expected
            .iter()
            .map(|&index| assert_some!(shown.get(index)).clone())
            .collect::<Vec<_>>();
        assert_eq!(move_tab(&shown, None, key, target), expected);
    }

    #[rstest]
    #[case::first_back(0, true, [0, 1, 2])]
    #[case::last_forward(2, false, [0, 1, 2])]
    #[case::middle_back(1, true, [1, 0, 2])]
    #[case::middle_forward(1, false, [0, 2, 1])]
    fn keyboard_moves_step_one_place_and_stop_at_the_ends(
        #[case] moved: usize,
        #[case] back: bool,
        #[case] expected: [usize; 3],
    ) {
        let shown = owned(&["a", "b", "c"]);
        let key = assert_some!(shown.get(moved));
        let expected = expected
            .iter()
            .map(|&index| assert_some!(shown.get(index)).clone())
            .collect::<Vec<_>>();
        assert_eq!(step_tab(&shown, None, key, back), expected);
    }

    #[test]
    fn the_open_tab_is_the_chosen_one_while_it_exists_else_the_most_actionable() {
        let mut thread = fixture("Payment holds API");
        let all = tabs(&thread);
        let pr_tab = assert_some!(all.get(1)).key.clone();
        assert_eq!(active_tab(&thread, &all, Some(&pr_tab), false), 1);
        assert_eq!(active_tab(&thread, &all, Some("pr:gone#1"), false), 0);

        // Without its one-click fixes, the ticket waits on others and the
        // pull request is the user's move.
        thread.actions.clear();
        if let Some(ticket) = thread.contexts.first_mut() {
            ticket.turn = Turn::Theirs;
        }
        assert_eq!(active_tab(&thread, &tabs(&thread), None, false), 1);
    }

    #[test]
    fn an_item_and_its_tab_are_unread_while_one_context_is() {
        let thread = fixture("Payment holds API");
        assert!(!is_unread(&thread));
        assert!(tabs(&thread).iter().all(|tab| !tab.unread));

        let thread = with_unread(thread, 1, "2026-12-10T11:00:00Z");
        assert!(is_unread(&thread));
        let unread = tabs(&thread)
            .into_iter()
            .filter(|tab| tab.unread)
            .map(|tab| tab.contexts)
            .collect::<Vec<_>>();
        assert_eq!(unread, [vec![1]]);
    }

    #[test]
    fn notes_cannot_be_marked_read_or_unread() {
        let thread = fixture("Payment holds API");
        let keys = readable_keys(&thread, 0..thread.contexts.len());
        let notes = thread
            .contexts
            .iter()
            .filter(|context| matches!(context.context, Context::Note(_)))
            .count();
        assert!(notes > 0, "the fixture has a note");
        assert_eq!(keys.len(), thread.contexts.len() - notes);
        assert!(keys.iter().all(|key| !key.starts_with("note:")));
        let notes_tab = assert_some!(tabs(&thread).into_iter().find(|tab| tab.key == NOTES_TAB));
        assert_eq!(notes_tab.readable_keys(), Vec::<String>::new());
    }
}
