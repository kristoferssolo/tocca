//! Sections, shelves, and grouping threads into them.

use crate::{
    domain::{Context, PrRole, PrState, PullRequest, Thread, ThreadState},
    ui::view::{
        reading::{is_unread, unread_count},
        step::asked_at,
    },
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::{cmp::Reverse, sync::Arc};

/// Threads sorted into the outline's sections.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Groups {
    /// Most recently updated first.
    pub inbox: Vec<Arc<Thread>>,
    /// Threads with an ask the user has not taken up and that are not in
    /// `inbox` yet. Most recently asked first.
    pub todo: Vec<Arc<Thread>>,
    /// Most recently updated first.
    pub waiting: Vec<Arc<Thread>>,
    /// Soonest to wake first.
    pub snoozed: Vec<Arc<Thread>>,
    /// Most recently settled first.
    pub settled: Vec<Arc<Thread>>,
    /// Unread threads in any state, most recently updated first.
    pub unread: Vec<Arc<Thread>>,
    /// Threads that are not settled with a pull request that
    /// [awaits the user's review](PullRequest::awaits_my_review), most
    /// recently updated first.
    pub reviews: Vec<Arc<Thread>>,
    /// Threads that are not settled with an open or draft pull request of
    /// the user's own, most recently updated first.
    pub my_prs: Vec<Arc<Thread>>,
}

impl Groups {
    #[must_use]
    pub fn of(threads: &[Arc<Thread>]) -> Self {
        let mut groups = Self::default();
        for thread in threads {
            let list = match thread.state {
                ThreadState::Inbox => &mut groups.inbox,
                ThreadState::Todo => &mut groups.todo,
                ThreadState::Waiting => &mut groups.waiting,
                ThreadState::Snoozed { .. } => &mut groups.snoozed,
                ThreadState::Settled { .. } => &mut groups.settled,
            };
            list.push(Arc::clone(thread));
            if is_unread(thread) {
                groups.unread.push(Arc::clone(thread));
            }
            if !matches!(thread.state, ThreadState::Settled { .. }) {
                let (review, mine) = open_pull_request_roles(thread);
                if review {
                    groups.reviews.push(Arc::clone(thread));
                }
                if mine {
                    groups.my_prs.push(Arc::clone(thread));
                }
            }
        }
        for list in [
            &mut groups.inbox,
            &mut groups.waiting,
            &mut groups.unread,
            &mut groups.reviews,
            &mut groups.my_prs,
        ] {
            list.sort_by_key(|thread| Reverse(thread.updated_at));
        }
        groups
            .todo
            .sort_by_cached_key(|thread| Reverse(asked_at(thread)));
        groups.snoozed.sort_by_key(|thread| mark_time(thread.state));
        groups
            .settled
            .sort_by_key(|thread| Reverse(mark_time(thread.state)));
        groups
    }

    /// The threads of `section`. Your move lists its items with their
    /// steps instead.
    #[must_use]
    pub fn section(&self, section: Section) -> &[Arc<Thread>] {
        match section {
            Section::Attention => &[],
            Section::Inbox => &self.inbox,
            Section::Todo => &self.todo,
            Section::Unread => &self.unread,
            Section::Reviews => &self.reviews,
            Section::MyPrs => &self.my_prs,
        }
    }

    /// How many threads in `section` are unread.
    #[must_use]
    pub fn section_unread(&self, section: Section) -> usize {
        unread_count(self.section(section))
    }

    /// The threads of shelf `which`.
    #[must_use]
    pub fn shelf(&self, which: Shelf) -> &[Arc<Thread>] {
        match which {
            Shelf::Waiting => &self.waiting,
            Shelf::Snoozed => &self.snoozed,
            Shelf::Settled => &self.settled,
        }
    }
}

/// Whether `thread` has pull requests that await the user's review, and open
/// or draft ones the user authored.
fn open_pull_request_roles(thread: &Thread) -> (bool, bool) {
    let mut review = false;
    let mut mine = false;
    for context in &thread.contexts {
        if let Context::PullRequest(pr) = &context.context {
            review |= PullRequest::awaits_my_review(pr);
            mine |= matches!(pr.role, PrRole::Author)
                && matches!(pr.state, PrState::Open | PrState::Draft);
            if review && mine {
                break;
            }
        }
    }
    (review, mine)
}

const fn mark_time(state: ThreadState) -> Option<Timestamp> {
    match state {
        ThreadState::Snoozed { until: at } | ThreadState::Settled { at } => Some(at),
        ThreadState::Inbox | ThreadState::Todo | ThreadState::Waiting => None,
    }
}

/// The part of the outline on show. Search results replace it while a query
/// is typed. The navigator lists them all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Section {
    /// What needs the user, one step at a time
    #[default]
    Attention,
    Inbox,
    Todo,
    Unread,
    Reviews,
    MyPrs,
}

impl Section {
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Attention => "Your move",
            Self::Inbox => "My work",
            Self::Todo => "Todo",
            Self::Unread => "Unread",
            Self::Reviews => "PR reviews",
            Self::MyPrs => "My PRs",
        }
    }
}

/// Work that is not the user's move, in a section of the left sidebar that
/// folds. The webview remembers which are open by their serialized names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shelf {
    Waiting,
    Snoozed,
    Settled,
}

impl Shelf {
    /// In the order the sidebar lists them
    pub const ALL: [Self; 3] = [Self::Waiting, Self::Snoozed, Self::Settled];

    /// The shelf that work in `state` is on, unless it is the user's move
    #[must_use]
    pub const fn of(state: ThreadState) -> Option<Self> {
        match state {
            ThreadState::Inbox | ThreadState::Todo => None,
            ThreadState::Waiting => Some(Self::Waiting),
            ThreadState::Snoozed { .. } => Some(Self::Snoozed),
            ThreadState::Settled { .. } => Some(Self::Settled),
        }
    }

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Waiting => "Their move",
            Self::Snoozed => "Snoozed",
            Self::Settled => "Settled",
        }
    }

    /// For DOM ids.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Snoozed => "snoozed",
            Self::Settled => "settled",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{ThreadId, TicketKey},
        ui::view::{
            step::asks,
            tests::{fixture, fixture_threads, ts, with_ask, with_unread},
        },
    };
    use claims::assert_some;
    use rstest::rstest;

    #[test]
    fn active_work_with_a_new_ask_stays_only_in_my_work() {
        let asked = with_ask(fixture("Payment holds API"), ts("2026-12-10T11:00:00Z"));
        let asked = with_unread(asked, 0, "2026-12-10T11:00:00Z");
        let calm = fixture("Invoice PDF footer");
        let mut new = fixture("Payment holds API");
        new.id = ThreadId::for_ticket(&assert_some!(TicketKey::parse("ORB-9999")));
        new.title = "Export holds".to_owned();
        new.state = ThreadState::Todo;
        let new = with_unread(new, 0, "2026-12-10T11:00:00Z");
        let groups = Groups::of(&[Arc::new(asked.clone()), Arc::new(calm), Arc::new(new)]);
        let titles = |group: &[Arc<Thread>]| -> Vec<String> {
            group.iter().map(|thread| thread.title.clone()).collect()
        };
        assert_eq!(titles(&groups.todo), ["Export holds"]);
        assert!(titles(&groups.inbox).contains(&"Payment holds API".to_owned()));
        assert!(asks(&asked), "it still shows that it asks something");
        for (section, unread) in [
            (Section::Inbox, 1),
            (Section::Todo, 1),
            (Section::Unread, 2),
            (Section::Reviews, 0),
        ] {
            assert_eq!(groups.section_unread(section), unread, "{section:?}");
        }

        let mut snoozed = asked;
        snoozed.state = ThreadState::Snoozed {
            until: ts("2026-12-11T09:00:00Z"),
        };
        assert!(!asks(&snoozed), "snoozed work does not ask");
    }

    #[test]
    fn groups_sort_each_section() {
        let groups = Groups::of(&fixture_threads());
        let titles = |group: &[Arc<Thread>]| -> Vec<String> {
            group.iter().map(|thread| thread.title.clone()).collect()
        };
        assert_eq!(
            titles(&groups.snoozed),
            [
                "Dace, QA environment data",
                "Normalize stored phone numbers"
            ]
        );
        assert_eq!(
            titles(&groups.settled),
            [
                "Drop legacy hold flags",
                "Statement period dates",
                "What is the daily refund limit now?"
            ]
        );
        let ages = groups
            .inbox
            .iter()
            .map(|thread| thread.updated_at)
            .collect::<Vec<_>>();
        assert!(ages.is_sorted_by(|newer, older| newer >= older), "{ages:?}");
    }

    #[rstest]
    #[case::not_approved(false, false, true)]
    #[case::approved(false, true, false)]
    #[case::requested_again(true, true, true)]
    fn pr_reviews_drops_a_pull_request_once_the_user_approves_it(
        #[case] requested: bool,
        #[case] approved_by_me: bool,
        #[case] listed: bool,
    ) {
        let mut thread = fixture("Template locale fallback");
        let Context::PullRequest(pr) = &mut thread.contexts[0].context else {
            panic!("expected a review");
        };
        pr.role = PrRole::Reviewer { requested };
        pr.approved_by_me = approved_by_me;
        let groups = Groups::of(&[Arc::new(thread)]);
        assert_eq!(groups.reviews.len(), usize::from(listed));
        assert_eq!(groups.waiting.len(), 1, "it still waits on its author");
    }
}
