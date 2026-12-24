//! Recent activity and upcoming wake-ups for the right sidebar.

use crate::{
    domain::{
        ChannelKind, Context, Message, PullRequest, ReviewDecision, Thread, ThreadId, ThreadState,
    },
    ui::{
        snooze::presets,
        time,
        view::{self, ContextIcon},
    },
};
use jiff::{Timestamp, tz::TimeZone};
use std::{fmt, sync::Arc};

/// One line in the right sidebar that opens a tab of an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub thread: ThreadId,
    /// The [`view::Tab::key`] to open
    pub tab: String,
    pub icon: ContextIcon,
    pub title: String,
    pub detail: String,
    pub at: Option<Timestamp>,
    pub unread: bool,
}

/// Entries the activity page lists at most.
const ACTIVITY_LIMIT: usize = 12;

#[derive(Clone, Copy)]
enum ActivityEvent<'a> {
    Message(&'a Message),
    Review(&'a PullRequest),
    Merge(u64),
}

/// The sidebar shows only a few rows. Keep those in order, preserving
/// source order for ties, and format their text after selection.
pub(super) fn keep_latest<T>(
    rows: &mut Vec<(Timestamp, T)>,
    limit: usize,
    at: Timestamp,
    value: T,
) {
    if rows.len() == limit {
        if rows.last().is_none_or(|(last, _)| at <= *last) {
            return;
        }
        rows.pop();
    }
    let position = rows.partition_point(|(other, _)| *other >= at);
    rows.insert(position, (at, value));
}

/// The latest activity in each context of `threads`, newest first: a
/// message from someone else, a review of the user's pull request with or
/// without comments, or a merge, at the time its source gives.
#[must_use]
pub fn recent_activity(threads: &[Arc<Thread>]) -> Vec<Entry> {
    let mut candidates = Vec::with_capacity(ACTIVITY_LIMIT);
    for thread in threads {
        for context in &thread.contexts {
            let Some((at, event)) = latest_event(&context.context) else {
                continue;
            };
            keep_latest(
                &mut candidates,
                ACTIVITY_LIMIT,
                at,
                (thread, context, event),
            );
        }
    }
    candidates
        .into_iter()
        .map(|(at, (thread, context, event))| Entry {
            thread: thread.id.clone(),
            tab: context.context.key(),
            icon: ContextIcon::for_context(&context.context),
            title: event_title(&context.context, event),
            detail: format!("{} · {}", thread.title, ShortPlace(&context.context)),
            at: Some(at),
            unread: context.unread.is_some(),
        })
        .collect()
}

/// The latest event in `context`, without allocating strings until the top
/// entries are chosen.
fn latest_event(context: &Context) -> Option<(Timestamp, ActivityEvent<'_>)> {
    let message =
        latest_from_others(context).map(|message| (message.at, ActivityEvent::Message(message)));
    let Context::PullRequest(pr) = context else {
        return message;
    };
    let review = pr.reviewed_at.map(|at| (at, ActivityEvent::Review(pr)));
    let merge = pr.merged_at.map(|at| (at, ActivityEvent::Merge(pr.number)));
    [message, review, merge]
        .into_iter()
        .flatten()
        .max_by_key(|(at, _)| *at)
}

fn event_title(context: &Context, event: ActivityEvent<'_>) -> String {
    match event {
        ActivityEvent::Message(message) => activity_title(context, message),
        ActivityEvent::Review(pr) => match pr.review {
            ReviewDecision::Approved => format!("#{} approved", pr.number),
            ReviewDecision::ChangesRequested => format!("Changes requested on #{}", pr.number),
            ReviewDecision::Pending => format!("#{} reviewed", pr.number),
        },
        ActivityEvent::Merge(number) => format!("#{number} merged"),
    }
}

pub(super) fn messages(context: &Context) -> &[Message] {
    match context {
        Context::Ticket(ticket) => &ticket.discussion.comments,
        Context::PullRequest(pr) => &pr.unanswered,
        Context::Slack(slack) => &slack.messages,
        Context::Note(_) => &[],
    }
}

fn latest_from_others(context: &Context) -> Option<&Message> {
    messages(context)
        .iter()
        .filter(|message| !message.from_me)
        .max_by_key(|message| message.at)
}

fn activity_title(context: &Context, message: &Message) -> String {
    let name = &message.author.name;
    if message.mentions_me {
        return format!("{name} mentioned you");
    }
    match context {
        Context::Slack(_) => format!("{name} replied"),
        _ => format!("{name} commented"),
    }
}

/// Zero-allocation formatter for [`short_place`].
pub(super) struct ShortPlace<'a>(pub(super) &'a Context);

impl fmt::Display for ShortPlace<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Context::Ticket(ticket) => f.write_str(ticket.key.as_str()),
            Context::PullRequest(pr) => write!(f, "{}#{}", view::repo_name(&pr.repo), pr.number),
            Context::Slack(slack) => match slack.kind {
                ChannelKind::Channel => write!(f, "#{}", slack.channel_name),
                ChannelKind::DirectMessage | ChannelKind::Group => {
                    f.write_str(&slack.channel_name)
                }
            },
            Context::Note(_) => f.write_str("Note"),
        }
    }
}

/// Where a context lives, in a few words: a ticket key, `repo#12`, or a
/// channel.
pub(super) fn short_place(context: &Context) -> String {
    ShortPlace(context).to_string()
}

/// Wake-ups the activity page lists at most.
const WAKE_UP_LIMIT: usize = 5;

/// A snoozed item and when it wakes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeUp {
    pub thread: ThreadId,
    pub title: String,
    pub when: String,
}

/// The snoozed items that wake soonest, leaving out those snoozed until
/// woken. `snoozed` is soonest first, as [`view::Groups::snoozed`] is.
#[must_use]
pub fn wake_ups(snoozed: &[Arc<Thread>], now: Timestamp, zone: &TimeZone) -> Vec<WakeUp> {
    snoozed
        .iter()
        .filter_map(|thread| match thread.state {
            ThreadState::Snoozed { until } if !presets::is_indefinite(until) => Some(WakeUp {
                thread: thread.id.clone(),
                title: thread.title.clone(),
                when: time::day(until, now, zone, true),
            }),
            _ => None,
        })
        .take(WAKE_UP_LIMIT)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        navigator::tests::{NOW, pr_thread, threads, ts, with_pr},
        view::Groups,
    };
    use claims::assert_some;

    #[test]
    fn activity_counts_reviews_without_comments_and_merges_at_their_times() {
        let threads = threads();
        let mut thread = pr_thread(&threads);
        with_pr(&mut thread, |pr| {
            pr.unanswered.clear();
            pr.review = ReviewDecision::Approved;
            pr.reviewed_at = Some(ts("2026-12-10T11:30:00Z"));
        });
        let entries = recent_activity(&[Arc::new(thread.clone())]);
        let review = assert_some!(entries.iter().find(|entry| entry.title == "#214 approved"));
        assert_eq!(review.at, Some(ts("2026-12-10T11:30:00Z")));
        assert_eq!(review.tab, "pr:brightmoor/ledger-api#214");

        with_pr(&mut thread, |pr| {
            pr.merged_at = Some(ts("2026-12-10T11:45:00Z"));
        });
        let entries = recent_activity(&[Arc::new(thread)]);
        let titles = entries
            .iter()
            .map(|entry| entry.title.as_str())
            .collect::<Vec<_>>();
        assert!(titles.contains(&"#214 merged"), "{titles:?}");
        assert!(
            !titles.contains(&"#214 approved"),
            "one entry per context: {titles:?}"
        );
    }

    #[test]
    fn activity_lists_others_latest_message_per_context_newest_first() {
        let threads = threads();
        let entries = recent_activity(&threads);
        assert!(entries.len() <= ACTIVITY_LIMIT);
        assert!(entries.windows(2).all(|pair| pair[0].at >= pair[1].at));
        let rihards = assert_some!(
            entries
                .iter()
                .find(|entry| entry.title == "Rihards commented")
        );
        assert_eq!(rihards.detail, "Payment holds API · ledger-api#214");
        assert!(
            entries.iter().all(|entry| !entry.title.starts_with("Me ")),
            "the user's own messages are not activity"
        );
    }

    #[test]
    fn wake_ups_list_timed_snoozes_soonest_first() {
        let threads = threads();
        let groups = Groups::of(&threads);
        let wakes = wake_ups(&groups.snoozed, ts(NOW), &TimeZone::UTC);
        assert!((1..=WAKE_UP_LIMIT).contains(&wakes.len()), "{wakes:?}");
        let snoozed_titles = groups
            .snoozed
            .iter()
            .map(|thread| thread.title.as_str())
            .collect::<Vec<_>>();
        assert!(
            wakes
                .iter()
                .all(|wake| snoozed_titles.contains(&wake.title.as_str()))
        );
    }
}
