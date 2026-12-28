//! The active item's details for the right sidebar: summary facts, blockers,
//! linked tabs, and recent replies.

use crate::{
    domain::{
        Awaited, AwaitedKind, Checks, Context, PrRole, PrState, PullRequest, ReviewDecision,
        Thread, ThreadId, ThreadState, Ticket,
    },
    mrkdwn,
    ui::{
        navigator::activity::{Entry, messages},
        time,
        view::{self, ContextIcon},
    },
};
use jiff::{Timestamp, tz::TimeZone};
use std::cmp::Reverse;

/// How a detail reads: ordinary, good news, or a problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Ok,
    Problem,
    Mine,
}

/// A labelled value in the details.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fact {
    pub label: &'static str,
    pub value: String,
    pub tone: Tone,
}

/// Something that holds the item up: a ticket that blocks it and is not
/// done, or anything it waits on someone else for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocker {
    /// `None` when the item as a whole waits
    pub icon: Option<ContextIcon>,
    pub title: String,
    pub detail: String,
    pub opens: Opens,
}

/// What a click on a [`Blocker`] opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opens {
    /// The blocking ticket's own item
    Item(ThreadId),
    /// A tab of the item itself, by its [`view::Tab::key`]
    Tab(ThreadId, String),
    /// A page in the browser
    Page(String),
    Nothing,
}

/// One tab of the item, with what its source says about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Linked {
    pub entry: Entry,
    /// The tab the item shows
    pub current: bool,
    /// Review and checks, for a pull request
    pub facts: Vec<Fact>,
}

/// The right sidebar's details of an item. Empty lists are left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Details {
    pub facts: Vec<Fact>,
    pub blockers: Vec<Blocker>,
    pub linked: Vec<Linked>,
    pub replies: Vec<Entry>,
}

/// Replies the details list at most.
const REPLY_LIMIT: usize = 3;

/// The details of `thread`. `tabs` are its tabs in the order shown, and
/// `current` the key of the one shown; `has_thread` says which ids the
/// inbox has, so a blocker with its own item opens it.
#[must_use]
pub fn details(
    thread: &Thread,
    tabs: &[view::Tab],
    current: Option<&str>,
    has_thread: impl Fn(&ThreadId) -> bool,
    now: Timestamp,
    zone: &TimeZone,
) -> Details {
    Details {
        facts: facts(thread, now, zone),
        blockers: blockers(thread, has_thread, now, zone),
        linked: tabs
            .iter()
            .filter_map(|tab| linked(thread, tab, current == Some(tab.key.as_str())))
            .collect(),
        replies: replies(thread),
    }
}

fn facts(thread: &Thread, now: Timestamp, zone: &TimeZone) -> Vec<Fact> {
    let plain = |label, value: String| Fact {
        label,
        value,
        tone: Tone::Plain,
    };
    let section = match thread.state {
        ThreadState::Inbox => "My work".to_owned(),
        ThreadState::Todo => "Todo".to_owned(),
        ThreadState::Waiting => "Waiting".to_owned(),
        ThreadState::Snoozed { .. } => "Snoozed".to_owned(),
        ThreadState::Settled { .. } => "Settled".to_owned(),
    };
    let mut facts = vec![plain("Section", section)];
    if let Some(next) = view::next_step(thread, now, zone) {
        facts.push(Fact {
            label: "Next",
            value: next.text,
            tone: if next.mine { Tone::Mine } else { Tone::Plain },
        });
    }
    facts.push(plain(
        "Updated",
        format!("{} ago", time::age(thread.updated_at, now)),
    ));
    facts
}

/// The tickets that block `thread`, then what it waits on others for.
fn blockers(
    thread: &Thread,
    has_thread: impl Fn(&ThreadId) -> bool,
    now: Timestamp,
    zone: &TimeZone,
) -> Vec<Blocker> {
    let mut found: Vec<Blocker> = Vec::new();
    let tickets = thread
        .contexts
        .iter()
        .filter_map(|context| match &context.context {
            Context::Ticket(ticket) => Some(ticket),
            _ => None,
        });
    for link in tickets.flat_map(Ticket::unresolved_blockers) {
        let other = &link.other;
        if found.iter().any(|seen| seen.title == other.key.as_str()) {
            continue;
        }
        let own = ThreadId::for_ticket(&other.key);
        found.push(Blocker {
            icon: Some(ContextIcon::Ticket),
            title: other.key.to_string(),
            detail: match (other.summary.is_empty(), other.status.is_empty()) {
                (false, false) => format!("{} · {}", other.summary, other.status),
                (false, true) => other.summary.clone(),
                (true, _) => other.status.clone(),
            },
            opens: if own != thread.id && has_thread(&own) {
                Opens::Item(own)
            } else {
                Opens::Page(other.url.clone())
            },
        });
    }
    found.extend(
        thread
            .awaited()
            .iter()
            .map(|awaited| awaited_blocker(thread, awaited, now, zone)),
    );
    found
}

fn awaited_blocker(
    thread: &Thread,
    awaited: &Awaited<'_>,
    now: Timestamp,
    zone: &TimeZone,
) -> Blocker {
    let Some(context) = awaited.context else {
        return Blocker {
            icon: None,
            title: if awaited.kind == AwaitedKind::Reply {
                "Waiting for a reply".to_owned()
            } else {
                "Waiting on someone else".to_owned()
            },
            detail: thread.waiting.map_or_else(String::new, |waiting| {
                format!("Since {}", time::day(waiting.at, now, zone, false))
            }),
            opens: Opens::Nothing,
        };
    };
    Blocker {
        icon: Some(ContextIcon::for_context(context)),
        title: view::long_label(context),
        detail: match awaited.kind {
            AwaitedKind::Review => "Waiting for review".to_owned(),
            AwaitedKind::Reply => "Waiting for a reply".to_owned(),
            AwaitedKind::Move => view::status(context).into_owned(),
        },
        opens: Opens::Tab(thread.id.clone(), context.key()),
    }
}

fn linked(thread: &Thread, tab: &view::Tab, current: bool) -> Option<Linked> {
    let contexts = tab
        .contexts
        .iter()
        .filter_map(|&index| thread.contexts.get(index))
        .collect::<Vec<_>>();
    let first = contexts.first()?;
    let context = &first.context;
    let (title, detail, facts) = match context {
        Context::Ticket(ticket) => {
            let detail = if ticket.unavailable.is_some() || ticket.summary.is_empty() {
                ticket.status.clone()
            } else {
                format!("{} · {}", ticket.summary, ticket.status)
            };
            (ticket.key.to_string(), detail, Vec::new())
        }
        Context::PullRequest(pr) => (
            view::long_label(context),
            pr.title.clone(),
            pull_request_facts(pr),
        ),
        Context::Slack(_) => (
            view::long_label(context),
            view::status(context).into_owned(),
            Vec::new(),
        ),
        Context::Note(_) => {
            let count = contexts.len();
            let detail = if count == 1 {
                "1 note".to_owned()
            } else {
                format!("{count} notes")
            };
            ("Notes".to_owned(), detail, Vec::new())
        }
    };
    Some(Linked {
        entry: Entry {
            thread: thread.id.clone(),
            tab: tab.key.clone(),
            icon: tab.icon,
            title,
            detail,
            at: None,
            unread: tab.unread,
        },
        current,
        facts,
    })
}

fn pull_request_facts(pr: &PullRequest) -> Vec<Fact> {
    if matches!(pr.state, PrState::Merged | PrState::Closed) {
        let value = if pr.state == PrState::Merged {
            "Merged"
        } else {
            "Closed"
        };
        return vec![Fact {
            label: "State",
            value: value.to_owned(),
            tone: Tone::Plain,
        }];
    }
    let (value, tone) = match (pr.role, pr.review) {
        (PrRole::Reviewer { requested: true }, _) => ("Requested from you", Tone::Mine),
        (_, ReviewDecision::Approved) => ("Approved", Tone::Ok),
        (_, ReviewDecision::ChangesRequested) => ("Changes requested", Tone::Problem),
        (_, ReviewDecision::Pending) => ("Pending", Tone::Plain),
    };
    let mut facts = vec![Fact {
        label: "Review",
        value: value.to_owned(),
        tone,
    }];
    let checks = match pr.checks {
        Checks::None => None,
        Checks::Pending => Some(("Running", Tone::Plain)),
        Checks::Passing => Some(("Passing", Tone::Ok)),
        Checks::Failing => Some(("Failing", Tone::Problem)),
    };
    if let Some((value, tone)) = checks {
        facts.push(Fact {
            label: "Checks",
            value: value.to_owned(),
            tone,
        });
    }
    facts
}

/// The latest messages from others in `thread`, newest first.
fn replies(thread: &Thread) -> Vec<Entry> {
    let mut latest = thread
        .contexts
        .iter()
        .flat_map(|context| {
            messages(&context.context)
                .iter()
                .map(move |message| (context, message))
        })
        .filter(|(_, message)| !message.from_me)
        .collect::<Vec<_>>();
    latest.sort_by_key(|(_, message)| Reverse(message.at));
    latest.truncate(REPLY_LIMIT);
    latest
        .into_iter()
        .map(|(context, message)| Entry {
            thread: thread.id.clone(),
            tab: context.context.key(),
            icon: ContextIcon::for_context(&context.context),
            title: format!(
                "{} · {}",
                message.author.name,
                view::long_label(&context.context)
            ),
            detail: mrkdwn::plain(&message.text),
            at: Some(message.at),
            unread: context.unread.is_some_and(|since| message.at > since),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{Message, Person, ThreadContext},
        ui::{
            attention::requests::tests::with_pull_request,
            navigator::tests::{NOW, id},
            view::tests::{fixture, fixture_threads, ts},
        },
    };
    use claims::assert_some;
    use rstest::rstest;

    #[test]
    fn replies_keep_source_order_when_a_late_arrival_pushes_out_a_tie() {
        let mut thread = fixture("Payment holds API");
        with_pull_request(&mut thread, |pr| {
            let comment = assert_some!(pr.unanswered.first()).clone();
            pr.unanswered = ["first", "second", "third", "newest"]
                .map(|text| Message {
                    text: text.to_owned(),
                    at: if text == "newest" {
                        ts(NOW)
                    } else {
                        ts("2026-12-10T11:59:00Z")
                    },
                    ..comment.clone()
                })
                .into();
        });
        let shown = replies(&thread)
            .into_iter()
            .map(|entry| entry.detail)
            .collect::<Vec<_>>();
        assert_eq!(shown, ["newest", "first", "second"]);
    }

    fn details_of(thread: &Thread, has: impl Fn(&ThreadId) -> bool) -> Details {
        let tabs = view::tabs(thread);
        let current = tabs.first().map(|tab| tab.key.clone());
        details(
            thread,
            &tabs,
            current.as_deref(),
            has,
            ts(NOW),
            &TimeZone::UTC,
        )
    }

    #[test]
    fn details_show_blockers_linked_work_with_review_state_and_replies() {
        let thread = fixture("Payment holds API");
        let details = details_of(&thread, |_| false);

        let blocker = assert_some!(details.blockers.first());
        assert_eq!(
            (blocker.title.as_str(), &blocker.opens),
            (
                "ORB-2111",
                &Opens::Page("https://brightmoor.jira.example/browse/ORB-2111".to_owned())
            )
        );
        assert_eq!(details.blockers.len(), 1, "only unresolved blockers");
        let opens_own = details_of(&thread, |id| id.as_str() == "ticket:ORB-2111");
        assert_eq!(
            assert_some!(opens_own.blockers.first()).opens,
            Opens::Item(id("ticket:ORB-2111"))
        );

        let tabs = details
            .linked
            .iter()
            .map(|link| link.entry.title.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            tabs,
            ["ORB-2108", "ledger-api#214", "#proj-payments", "Notes"]
        );
        assert!(assert_some!(details.linked.first()).current);
        let pr = assert_some!(details.linked.get(1));
        let facts = pr
            .facts
            .iter()
            .map(|fact| (fact.label, fact.value.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(facts, [("Review", "Pending"), ("Checks", "Passing")]);
        assert_eq!(assert_some!(details.linked.get(3)).facts, []);

        let replies = details
            .replies
            .iter()
            .map(|reply| reply.title.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            replies,
            [
                "Rihards · ledger-api#214",
                "Rihards · ledger-api#214",
                "Elza · #proj-payments"
            ]
        );
        let section = assert_some!(details.facts.first());
        assert_eq!(
            (section.label, section.value.as_str()),
            ("Section", "My work")
        );
    }

    #[rstest]
    #[case::question_asked("Analyse refund total drift", &[("Dace", "Waiting for a reply")])]
    #[case::waiting_by_hand("VAT rounding on credit notes", &[("#proj-invoicing", "Waiting for a reply")])]
    #[case::conversation_set_to_waiting("Which migration goes first on Friday?", &[("Rihards, Elza", "Waiting for a reply")])]
    #[case::reviewed_by_me("Template locale fallback", &[("notify-service#85", "Open, changes requested")])]
    #[case::not_shared_for_review_yet("Hold expiry", &[])]
    fn details_show_what_the_item_waits_on_others_for(
        #[case] title: &str,
        #[case] expected: &[(&str, &str)],
    ) {
        let threads = fixture_threads();
        let thread = assert_some!(threads.iter().find(|thread| thread.title == title));
        let blockers = details_of(thread, |_| false).blockers;
        let shown = blockers
            .iter()
            .map(|blocker| (blocker.title.as_str(), blocker.detail.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(shown, expected);
    }

    #[test]
    fn a_reply_after_the_read_mark_is_unread() {
        let mut thread = fixture("Payment holds API");
        let pr_index = assert_some!(
            thread
                .contexts
                .iter()
                .position(|context| matches!(context.context, Context::PullRequest(_)))
        );
        let context: &mut ThreadContext = assert_some!(thread.contexts.get_mut(pr_index));
        context.unread = Some(ts("2026-12-10T06:30:00Z"));
        if let Context::PullRequest(pr) = &mut context.context {
            pr.unanswered.push(Message {
                author: Person {
                    id: "dace".to_owned(),
                    name: "Dace".to_owned(),
                },
                from_me: false,
                text: "*Looks* good".to_owned(),
                at: ts("2026-12-10T11:00:00Z"),
                url: None,
                mentions_me: false,
            });
        }
        let details = details_of(&thread, |_| false);
        let latest = assert_some!(details.replies.first());
        assert_eq!(latest.detail, "Looks good", "mrkdwn reads as plain text");
        assert!(latest.unread);
        assert!(details.replies.iter().skip(1).all(|reply| !reply.unread));
    }
}
