//! Shared inputs for the manual benchmarks and snapshot tests.

use crate::domain::{
    Action, ChannelKind, Checks, Context, Discussion, Message, Person, PrRole, PrState,
    PullRequest, Relations, ReviewDecision, SlackThread, Staging, StatusCategory, Thread,
    ThreadContext, ThreadId, ThreadState, Ticket, TicketKey, Turn,
};
use claims::assert_ok;
use jiff::{SignedDuration, Timestamp};
use std::{sync::Arc, time::Duration};

pub const REPO: &str = "acme/backend-service";

pub fn ticket(idx: u32, at: Timestamp) -> Ticket {
    Ticket {
        key: TicketKey::parse(&format!("OPS-{idx}")).expect("valid ticket key"),
        summary: format!("Harden background sync retry queue and metrics batch #{idx}"),
        status: "In Progress".to_owned(),
        category: StatusCategory::InProgress,
        url: format!("https://jira.example.test/browse/OPS-{idx}"),
        updated_at: at,
        discussion: Discussion::default(),
        relations: Relations::default(),
        not_mine: false,
        unavailable: None,
    }
}

pub fn pull_request(repo: &str, idx: u64, comments: u32, at: Timestamp) -> PullRequest {
    let unanswered = (1_u32..=comments)
        .map(|comment| Message {
            author: Person {
                id: format!("rev-{comment}"),
                name: format!("Reviewer {comment}"),
            },
            from_me: false,
            text: format!(
                "Should we cap retries when the upstream returns 429 on attempt {comment}?"
            ),
            at,
            url: Some(format!(
                "https://github.example.test/{repo}/pull/{idx}#r{comment}"
            )),
            mentions_me: false,
        })
        .collect();
    PullRequest {
        repo: repo.to_owned(),
        number: idx,
        title: format!("OPS-{idx}: Tighten idempotency checks for webhook ingest"),
        url: format!("https://github.example.test/{repo}/pull/{idx}"),
        description: String::new(),
        author: Person {
            id: format!("dev-{idx}"),
            name: format!("Developer {idx}"),
        },
        role: if idx.is_multiple_of(2) {
            PrRole::Author
        } else {
            PrRole::Reviewer { requested: true }
        },
        state: PrState::Open,
        checks: Checks::Passing,
        review: ReviewDecision::Pending,
        unanswered,
        reviewers: Vec::new(),
        reviewed_at: None,
        approved_by_me: false,
        my_reviewed_at: None,
        ticket: TicketKey::parse(&format!("OPS-{idx}")),
        updated_at: at,
        merged_at: None,
        head_branch: String::new(),
        base_branch: String::new(),
        staging: Staging::Untracked,
    }
}

pub fn slack(idx: u32, at: Timestamp, text: impl Fn(u32) -> String) -> Context {
    let messages = (1_u32..=3)
        .map(|msg| Message {
            author: Person {
                id: format!("U{msg:04}"),
                name: format!("Teammate {msg}"),
            },
            from_me: msg == 2,
            text: text(msg),
            at,
            url: None,
            mentions_me: false,
        })
        .collect();
    Context::Slack(SlackThread {
        skipped: 0,
        skipped_mention_at: None,
        channel_id: format!("C01OPS{idx:03}"),
        channel_name: "backend-ops".to_owned(),
        kind: ChannelKind::Channel,
        thread_ts: format!("171257{idx:04}.000100"),
        permalink: format!(
            "https://slack.example.test/archives/C01OPS{idx:03}/p171257{idx:04}000100"
        ),
        messages,
        ticket: TicketKey::parse(&format!("OPS-{idx}")),
    })
}

pub fn print_stats(label: &str, mut samples: Vec<Duration>) {
    samples.sort_unstable();
    let count = u32::try_from(samples.len()).expect("sample count fits u32");
    let total_ms: f64 = samples.iter().map(|d| d.as_secs_f64() * 1000.0).sum();
    let min_ms = samples[0].as_secs_f64() * 1000.0;
    let p50_ms = samples[samples.len() / 2].as_secs_f64() * 1000.0;
    let p95_ms = samples[samples.len().saturating_mul(95) / 100].as_secs_f64() * 1000.0;
    let mean_ms = total_ms / f64::from(count);
    println!("{label}: min={min_ms:.4} p50={p50_ms:.4} p95={p95_ms:.4} mean={mean_ms:.4}");
}

/// The same snapshot for startup and inbox reads
pub fn contexts_500() -> (Vec<Context>, Vec<Context>, Vec<Context>, Timestamp) {
    let at = assert_ok!("2026-12-11T10:00:00Z".parse());
    let jira = (1..=150)
        .map(|idx| {
            Context::Ticket(Ticket {
                summary: format!("Harden background sync retry queue batch #{idx}"),
                ..ticket(idx, at)
            })
        })
        .collect();
    let github = (1..=150)
        .map(|idx| {
            let mut pr = pull_request(REPO, idx, 1, at);
            pr.unanswered[0].text = "Should we cap retries when upstream returns 429?".to_owned();
            Context::PullRequest(pr)
        })
        .collect();
    let slack = (1..=200)
        .map(|idx| {
            slack(idx, at, |msg| {
                format!("Rollout status for OPS-{idx} message {msg}")
            })
        })
        .collect();
    (jira, github, slack, at)
}

pub fn threads() -> Vec<Arc<Thread>> {
    let now: Timestamp = assert_ok!("2026-12-11T10:00:00Z".parse());
    (1_u32..=200)
        .map(|idx| {
            let at = assert_ok!(now.checked_sub(SignedDuration::from_mins(i64::from(idx))));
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
                format!("Harden background sync retry queue v1 #{idx}")
            } else {
                format!("Harden background sync retry queue #{idx}")
            };
            let ticket = Ticket {
                summary: format!("Summary #{idx}"),
                ..ticket(idx, at)
            };
            let key = ticket.key.clone();
            let mut pr = pull_request(REPO, u64::from(idx), 1, at);
            pr.title = format!("OPS-{idx}: Fix retry");
            pr.role = PrRole::Author;
            let comment = &mut pr.unanswered[0];
            comment.author.name = "Reviewer".to_owned();
            comment.text = "Looks good, one question on retry budget.".to_owned();
            comment.url = None;
            let contexts = [Context::Ticket(ticket), Context::PullRequest(pr)]
                .into_iter()
                .map(|context| ThreadContext {
                    context,
                    turn: Turn::Mine,
                    manual: None,
                    ask: None,
                    placed: None,
                    unread: None,
                })
                .collect();
            Arc::new(Thread {
                id: ThreadId::for_ticket(&key),
                title,
                project: Some("backend-service".to_owned()),
                contexts,
                state,
                actions: vec![Action::TransitionTicket {
                    key,
                    to_status: "In review".to_owned(),
                }],
                automatic: Vec::new(),
                ready: Vec::new(),
                waiting: None,
                asked: None,
                updated_at: at,
            })
        })
        .collect()
}
