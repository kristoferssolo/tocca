//! What the sidebar and the thread panel show for a thread, kept apart from
//! the components so it can be tested without rendering.

use crate::{
    api::SourceStatus,
    domain::{
        Action, ChannelKind, Checks, Context, Message, PrRole, PrState, PullRequest,
        ReviewDecision, SlackThread, Thread, ThreadContext, ThreadState, Turn,
    },
    ui::time,
};
use jiff::{Timestamp, tz::TimeZone};
use std::{
    cmp::Reverse,
    mem::{Discriminant, discriminant},
    sync::Arc,
};

/// The kinds of context a sidebar row shows one icon for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextIcon {
    Ticket,
    PullRequest,
    Review,
    Merged,
    Slack,
    Note,
}

impl ContextIcon {
    #[must_use]
    pub const fn for_context(context: &Context) -> Self {
        match context {
            Context::Ticket(_) => Self::Ticket,
            Context::PullRequest(pr) => match (pr.state, pr.role) {
                (PrState::Merged, _) => Self::Merged,
                (_, PrRole::Reviewer { .. }) => Self::Review,
                (_, PrRole::Author) => Self::PullRequest,
            },
            Context::Slack(_) => Self::Slack,
            Context::Note(_) => Self::Note,
        }
    }
}

/// One icon on the third line of a sidebar row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowIcon {
    pub icon: ContextIcon,
    /// Some context of this kind is the user's move.
    pub mine: bool,
    pub label: String,
}

/// One icon per kind of context, in thread order. Several pull requests share
/// one icon, which is lit when any of them is the user's move.
#[must_use]
pub fn row_icons(thread: &Thread) -> Vec<RowIcon> {
    let mut icons: Vec<(Discriminant<Context>, RowIcon)> = Vec::new();
    for ThreadContext { context, turn } in &thread.contexts {
        let mine = *turn == Turn::Mine;
        let kind = discriminant(context);
        match icons.iter_mut().find(|(seen, _)| *seen == kind) {
            Some((_, icon)) if mine && !icon.mine => *icon = row_icon(context, mine),
            Some(_) => {}
            None => icons.push((kind, row_icon(context, mine))),
        }
    }
    icons.into_iter().map(|(_, icon)| icon).collect()
}

fn row_icon(context: &Context, mine: bool) -> RowIcon {
    RowIcon {
        icon: ContextIcon::for_context(context),
        mine,
        label: status(context),
    }
}

/// What sits next to the key on the third sidebar line: a ticket key, else a
/// pull request number and its author, else the person a Slack thread waits on.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Subject {
    pub key: Option<String>,
    pub person: Option<String>,
}

#[must_use]
pub fn subject(thread: &Thread) -> Subject {
    let contexts = || thread.contexts.iter().map(|context| &context.context);
    let ticket_key = contexts().find_map(|context| match context {
        Context::Ticket(ticket) => Some(ticket.key.to_string()),
        Context::PullRequest(PullRequest { ticket, .. })
        | Context::Slack(SlackThread { ticket, .. }) => ticket.as_ref().map(ToString::to_string),
        Context::Note(_) => None,
    });
    if ticket_key.is_some() {
        return Subject {
            key: ticket_key,
            person: None,
        };
    }
    contexts()
        .find_map(|context| match context {
            Context::PullRequest(pr) => Some(Subject {
                key: Some(format!("#{}", pr.number)),
                person: matches!(pr.role, PrRole::Reviewer { .. }).then(|| pr.author.name.clone()),
            }),
            Context::Slack(slack) => Some(Subject {
                key: None,
                person: slack
                    .messages
                    .iter()
                    .rev()
                    .find(|message| !message.from_me)
                    .map(|message| message.author.name.clone()),
            }),
            Context::Ticket(_) | Context::Note(_) => None,
        })
        .unwrap_or_default()
}

/// The muted status beside a context's name.
#[must_use]
pub fn status(context: &Context) -> String {
    match context {
        Context::Ticket(ticket) => ticket.status.clone(),
        Context::PullRequest(pr) => pull_request_status(pr),
        Context::Slack(slack) => match slack.kind {
            ChannelKind::DirectMessage => "Direct message".to_owned(),
            ChannelKind::Group => "Group".to_owned(),
            ChannelKind::Channel => match unanswered(slack).len() {
                0 => "Answered".to_owned(),
                1 => "1 unanswered".to_owned(),
                count => format!("{count} unanswered"),
            },
        },
        Context::Note(_) => "Note".to_owned(),
    }
}

fn pull_request_status(pr: &PullRequest) -> String {
    let state = match pr.state {
        PrState::Draft => "Draft",
        PrState::Open => "Open",
        PrState::Merged => return "Merged".to_owned(),
        PrState::Closed => return "Closed".to_owned(),
    };
    let detail = match (pr.role, pr.review, pr.checks) {
        (PrRole::Reviewer { requested: true }, _, _) => "review requested",
        (_, ReviewDecision::ChangesRequested, _) => "changes requested",
        (_, _, Checks::Failing) => "checks failing",
        (_, ReviewDecision::Approved, _) => "approved",
        (_, _, Checks::Pending) => "checks running",
        (_, _, Checks::Passing) => "checks passed",
        (_, _, Checks::None) => return state.to_owned(),
    };
    format!("{state}, {detail}")
}

/// Messages after the user's last reply in a Slack thread.
#[must_use]
pub fn unanswered(slack: &SlackThread) -> &[Message] {
    let start = slack
        .messages
        .iter()
        .rposition(|message| message.from_me)
        .map_or(0, |mine| mine.saturating_add(1));
    slack.messages.get(start..).unwrap_or_default()
}

/// Threads sorted into the sidebar's sections.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Groups {
    /// Most recently updated first.
    pub inbox: Vec<Arc<Thread>>,
    /// Most recently updated first.
    pub waiting: Vec<Arc<Thread>>,
    /// Soonest to wake first.
    pub snoozed: Vec<Arc<Thread>>,
    /// Most recently settled first.
    pub settled: Vec<Arc<Thread>>,
}

impl Groups {
    #[must_use]
    pub fn of(threads: &[Arc<Thread>]) -> Self {
        let mut groups = Self::default();
        for thread in threads {
            let group = match thread.state {
                ThreadState::Inbox => &mut groups.inbox,
                ThreadState::Waiting => &mut groups.waiting,
                ThreadState::Snoozed { .. } => &mut groups.snoozed,
                ThreadState::Settled { .. } => &mut groups.settled,
            };
            group.push(Arc::clone(thread));
        }
        groups
            .inbox
            .sort_by_key(|thread| Reverse(thread.updated_at));
        groups
            .waiting
            .sort_by_key(|thread| Reverse(thread.updated_at));
        groups.snoozed.sort_by_key(|thread| mark_time(thread.state));
        groups
            .settled
            .sort_by_key(|thread| Reverse(mark_time(thread.state)));
        groups
    }
}

const fn mark_time(state: ThreadState) -> Option<Timestamp> {
    match state {
        ThreadState::Snoozed { until: at } | ThreadState::Settled { at } => Some(at),
        ThreadState::Inbox | ThreadState::Waiting => None,
    }
}

/// Stable key for a context block inside the thread panel.
#[must_use]
pub fn context_key(context: &Context) -> String {
    match context {
        Context::Ticket(ticket) => format!("ticket:{}", ticket.key),
        Context::PullRequest(pr) => format!("pr:{}#{}", pr.repo, pr.number),
        Context::Slack(slack) => format!("slack:{}/{}", slack.channel_id, slack.thread_ts),
        Context::Note(note) => format!("note:{}", note.id.0),
    }
}

/// The one-click fix offered for `context`, if any.
#[must_use]
pub fn context_action<'a>(context: &Context, actions: &'a [Action]) -> Option<&'a Action> {
    actions.iter().find(|action| match (action, context) {
        (Action::TransitionTicket { key, .. }, Context::Ticket(ticket)) => *key == ticket.key,
        (Action::ShareForReview { repo, number }, Context::PullRequest(pr)) => {
            *repo == pr.repo && *number == pr.number
        }
        _ => false,
    })
}

/// The button text of a one-click fix.
#[must_use]
pub fn action_label(action: &Action) -> String {
    match action {
        Action::TransitionTicket { to_status, .. } => format!("Move to {to_status}"),
        Action::ShareForReview { .. } => "Share for review".to_owned(),
    }
}

/// The sidebar's sync status: `Syncing…` while a refresh runs or a source
/// has not synced yet, the sources whose last sync failed, or the age of the
/// oldest sync. `None` when no source is configured.
#[must_use]
pub fn sync_label(sources: &[SourceStatus], syncing: bool, now: Timestamp) -> Option<String> {
    let configured: Vec<&SourceStatus> =
        sources.iter().filter(|source| source.configured).collect();
    if configured.is_empty() {
        return None;
    }
    if syncing {
        return Some("Syncing…".to_owned());
    }
    let failed: Vec<&str> = configured
        .iter()
        .filter(|source| source.last_error.is_some())
        .map(|source| source.name.as_str())
        .collect();
    if !failed.is_empty() {
        return Some(format!("{} sync failed", failed.join(", ")));
    }
    let oldest = configured
        .iter()
        .map(|source| source.last_synced_at)
        .min()
        .flatten();
    let Some(oldest) = oldest else {
        return Some("Syncing…".to_owned());
    };
    let age = time::age(oldest, now);
    Some(if age == "0m" {
        "Synced just now".to_owned()
    } else {
        format!("Synced {age} ago")
    })
}

/// Every source's last sync error, one per line, for a tooltip.
#[must_use]
pub fn sync_errors(sources: &[SourceStatus]) -> String {
    sources
        .iter()
        .filter_map(|source| {
            let error = source.last_error.as_ref()?;
            Some(format!("{}: {error}", source.name))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// What the right edge of a collapsed-group row shows.
#[must_use]
pub fn group_label(thread: &Thread, now: Timestamp, zone: &TimeZone) -> String {
    match thread.state {
        ThreadState::Inbox | ThreadState::Waiting => time::age(thread.updated_at, now),
        ThreadState::Snoozed { until } => time::day(until, now, zone, true),
        ThreadState::Settled { at } => time::day(at, now, zone, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures;
    use claims::{assert_ok, assert_some};
    use rstest::rstest;

    fn ts(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    fn fixture(title: &str) -> Thread {
        let threads = assert_some!(fixtures::threads(ts("2026-12-10T12:00:00Z")));
        assert_some!(threads.into_iter().find(|thread| thread.title == title))
    }

    #[test]
    fn slack_messages_after_the_last_reply_are_unanswered() {
        let thread = fixture("Which migration goes first on Friday?");
        let Some(Context::Slack(slack)) = thread.contexts.first().map(|c| &c.context) else {
            panic!("expected a Slack context");
        };
        assert_eq!(unanswered(slack), []);

        let thread = fixture("Can you check the EE VAT rounding case?");
        let Some(Context::Slack(slack)) = thread.contexts.first().map(|c| &c.context) else {
            panic!("expected a Slack context");
        };
        assert_eq!(unanswered(slack).len(), 2);
    }

    #[test]
    fn ticket_threads_show_the_key_and_review_threads_the_author() {
        assert_eq!(
            subject(&fixture("Payment holds API")),
            Subject {
                key: Some("ORB-2108".to_owned()),
                person: None
            }
        );
        assert_eq!(
            subject(&fixture("Retry failed webhook deliveries")),
            Subject {
                key: Some("#88".to_owned()),
                person: Some("Edgars".to_owned())
            }
        );
        assert_eq!(
            subject(&fixture("Should the welcome email wait until KYC passes?")).person,
            Some("Dace".to_owned())
        );
    }

    #[test]
    fn row_icons_light_only_the_users_moves() {
        let icons = row_icons(&fixture("Invoice PDF footer"));
        let lit: Vec<(ContextIcon, bool)> =
            icons.iter().map(|icon| (icon.icon, icon.mine)).collect();
        assert_eq!(
            lit,
            [(ContextIcon::Ticket, true), (ContextIcon::Merged, false)]
        );
    }

    #[test]
    fn groups_sort_each_section() {
        let threads: Vec<Arc<Thread>> = assert_some!(fixtures::threads(ts("2026-12-10T12:00:00Z")))
            .into_iter()
            .map(Arc::new)
            .collect();
        let groups = Groups::of(&threads);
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
        let ages: Vec<Timestamp> = groups
            .inbox
            .iter()
            .map(|thread| thread.updated_at)
            .collect();
        assert!(ages.is_sorted_by(|newer, older| newer >= older), "{ages:?}");
    }

    #[test]
    fn actions_attach_to_the_matching_context() {
        let thread = fixture("Payment holds API");
        let labels: Vec<Option<String>> = thread
            .contexts
            .iter()
            .map(|context| context_action(&context.context, &thread.actions).map(action_label))
            .collect();
        assert_eq!(
            labels,
            [
                Some("Move to In review".to_owned()),
                Some("Share for review".to_owned()),
                None,
                None
            ]
        );
        let other = fixture("Invoice PDF footer");
        let foreign = assert_some!(other.contexts.first());
        assert_eq!(context_action(&foreign.context, &thread.actions), None);
    }

    #[test]
    fn context_keys_identify_every_context_in_a_thread_uniquely() {
        let thread = fixture("Payment holds API");
        let keys: Vec<String> = thread
            .contexts
            .iter()
            .map(|context| context_key(&context.context))
            .collect();
        let unique: std::collections::HashSet<&str> = keys.iter().map(String::as_str).collect();
        assert_eq!(unique.len(), keys.len());
        assert!(keys.iter().any(|key| key.starts_with("ticket:")));
        assert!(keys.iter().any(|key| key.starts_with("pr:")));
        assert!(keys.iter().any(|key| key.starts_with("slack:")));
        assert!(keys.iter().any(|key| key.starts_with("note:")));
    }

    fn source(
        name: &str,
        configured: bool,
        synced: Option<&str>,
        error: Option<&str>,
    ) -> SourceStatus {
        SourceStatus {
            name: name.to_owned(),
            configured,
            last_synced_at: synced.map(ts),
            last_error: error.map(ToOwned::to_owned),
        }
    }

    #[rstest]
    #[case::nothing_configured(vec![source("Jira", false, None, None)], false, None)]
    #[case::refresh_running(
        vec![source("Jira", true, Some("2026-12-10T11:00:00Z"), Some("timeout"))],
        true,
        Some("Syncing…")
    )]
    #[case::first_sync_pending(
        vec![source("Jira", true, None, None), source("GitHub", true, Some("2026-12-10T11:00:00Z"), None)],
        false,
        Some("Syncing…")
    )]
    #[case::failures_name_the_sources(
        vec![
            source("Jira", true, Some("2026-12-10T11:00:00Z"), Some("timeout")),
            source("GitHub", true, Some("2026-12-10T11:00:00Z"), Some("rate limited")),
            source("Slack", false, None, Some("stale")),
        ],
        false,
        Some("Jira, GitHub sync failed")
    )]
    #[case::oldest_sync(
        vec![
            source("Jira", true, Some("2026-12-10T11:55:00Z"), None),
            source("GitHub", true, Some("2026-12-10T11:00:00Z"), None),
            source("Slack", false, None, None),
        ],
        false,
        Some("Synced 1h ago")
    )]
    #[case::just_now(vec![source("Jira", true, Some("2026-12-10T11:59:40Z"), None)], false, Some("Synced just now"))]
    fn sync_label_summarizes_configured_sources(
        #[case] sources: Vec<SourceStatus>,
        #[case] syncing: bool,
        #[case] expected: Option<&str>,
    ) {
        assert_eq!(
            sync_label(&sources, syncing, ts("2026-12-10T12:00:00Z")).as_deref(),
            expected
        );
    }

    fn bench_threads_200() -> Vec<Arc<Thread>> {
        use crate::domain::{Person, StatusCategory, ThreadId, Ticket, TicketKey, Turn};

        let now = ts("2026-12-11T10:00:00Z");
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
                Arc::new(Thread {
                    id: ThreadId::for_ticket(&key),
                    title: format!("Harden background sync retry queue batch #{idx}"),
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
                            }),
                            turn: Turn::Mine,
                        },
                    ],
                    state,
                    actions: vec![Action::TransitionTicket {
                        key,
                        to_status: "In review".to_owned(),
                    }],
                    updated_at: at,
                })
            })
            .collect()
    }

    #[test]
    #[ignore = "manual performance benchmark"]
    fn benchmark_ui_view_200_threads() {
        use std::time::{Duration, Instant};

        const ITERATIONS: usize = 500;
        let threads = bench_threads_200();

        for _ in 0..20 {
            std::hint::black_box(Groups::of(&threads));
        }

        let mut groups_of = Vec::with_capacity(ITERATIONS);
        for _ in 0..ITERATIONS {
            let start = Instant::now();
            let g = Groups::of(&threads);
            groups_of.push(start.elapsed());
            assert_eq!(g.inbox.len(), 50);
            std::hint::black_box(g);
        }

        let mut row_prep_50 = Vec::with_capacity(ITERATIONS);
        for _ in 0..ITERATIONS {
            let start = Instant::now();
            for thread in threads.iter().take(50) {
                std::hint::black_box(subject(thread));
                std::hint::black_box(row_icons(thread));
                std::hint::black_box(crate::ui::badge::Badge::for_thread(thread));
            }
            row_prep_50.push(start.elapsed());
        }

        let print = |label: &str, mut samples: Vec<Duration>| {
            samples.sort_unstable();
            let count = u32::try_from(samples.len()).expect("fits u32");
            let total_ms: f64 = samples.iter().map(|d| d.as_secs_f64() * 1000.0).sum();
            let min_ms = samples[0].as_secs_f64() * 1000.0;
            let p50_ms = samples[samples.len() / 2].as_secs_f64() * 1000.0;
            let p95_ms = samples[samples.len().saturating_mul(95) / 100].as_secs_f64() * 1000.0;
            let mean_ms = total_ms / f64::from(count);
            println!("{label}: min={min_ms:.4} p50={p50_ms:.4} p95={p95_ms:.4} mean={mean_ms:.4}");
        };
        println!("BENCHMARK_UI_VIEW_200_THREADS threads=200 inbox=50");
        print("groups_of_200_ms", groups_of);
        print("row_prep_50_ms", row_prep_50);
    }
}
