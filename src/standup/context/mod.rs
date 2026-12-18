use crate::{
    domain::{
        Awaited, AwaitedKind, Context, PrRole, PrState, PullRequest, SlackThread, StatusCategory,
        Thread, ThreadState, TicketKey, TicketLink,
    },
    standup::{reported::Reported, window::MeetingWindow},
};
use jiff::Timestamp;
use std::collections::BTreeSet;

/// Something a work item shows was finished
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    /// Identifies it across standups, whatever its title becomes
    pub evidence: String,
    /// The tickets it finished, which closing later would not make new work
    pub covers: Vec<String>,
    pub detail: String,
}

impl Finished {
    const fn new(evidence: String, detail: String) -> Self {
        Self {
            evidence,
            covers: Vec::new(),
            detail,
        }
    }
}

/// Decides which finished work is new to the standup for one meeting
pub struct Scope<'a> {
    window: &'a MeetingWindow,
    reported: &'a Reported,
    /// The tickets that merged pull requests of the user name, in any work
    /// item. The merge reports their work, and they often close much later.
    merged: BTreeSet<&'a TicketKey>,
}

impl<'a> Scope<'a> {
    pub fn new(threads: &[&'a Thread], window: &'a MeetingWindow, reported: &'a Reported) -> Self {
        let merged = threads
            .iter()
            .flat_map(|thread| &thread.contexts)
            .filter_map(|context| match &context.context {
                Context::PullRequest(pr) if is_my_merge(pr) => pr.ticket.as_ref(),
                _ => None,
            })
            .collect();
        Self {
            window,
            reported,
            merged,
        }
    }

    /// What `thread` shows was finished in the reporting window, without
    /// what an earlier standup reported.
    ///
    /// Tickets and pull requests are dated by their own times, whatever the
    /// state of the work item: an item settles again whenever the user
    /// dismisses it, and can stay open long after its work is done. Only an
    /// item without any such work is reported by the time it settled, with
    /// what was said in Slack until then.
    pub fn finished(&self, thread: &Thread) -> Vec<Finished> {
        let (start, end) = (self.window.recent_start, self.window.recent_end);
        let mut found = Vec::new();
        let mut has_other_work = false;
        // `at` is when it was finished, unless another work item reports it
        let mut sort = |at: Option<Timestamp>, build: &mut dyn FnMut() -> Finished| {
            if at.is_some_and(|at| start < at && at <= end) {
                let finished = build();
                if self.is_new(&finished) {
                    found.push(finished);
                } else {
                    has_other_work = true;
                }
            } else {
                has_other_work = true;
            }
        };
        let tickets = || {
            thread
                .contexts
                .iter()
                .filter_map(|context| match &context.context {
                    Context::Ticket(ticket) => Some(ticket),
                    _ => None,
                })
        };
        for context in &thread.contexts {
            match &context.context {
                Context::PullRequest(pr) if is_my_merge(pr) => {
                    sort(pr.merged_at.or(Some(pr.updated_at)), &mut || {
                        let mut merge = Finished::new(
                            pr_evidence(pr, "merged"),
                            format!("My pull request was merged: {}", pr.title),
                        );
                        merge.covers = pr.ticket.iter().map(ticket_evidence).collect();
                        merge
                    });
                }
                Context::PullRequest(pr) => {
                    if let Some(kind) = closed_or_reviewed_kind(pr) {
                        sort(Some(pr.updated_at), &mut || kind.finish(pr));
                    }
                }
                Context::Ticket(ticket) if ticket.category == StatusCategory::Done => {
                    let at = (!self.merged.contains(&ticket.key)).then_some(ticket.updated_at);
                    sort(at, &mut || {
                        let detail = format!(
                            "Assigned ticket status is {}: {}",
                            ticket.status, ticket.summary,
                        );
                        Finished::new(ticket_evidence(&ticket.key), detail)
                    });
                }
                _ => {}
            }
        }
        let settled_at = match thread.state {
            ThreadState::Settled { at } if start < at && at <= end => at,
            _ => return found,
        };
        if found.is_empty() && has_other_work {
            return found;
        }
        // Without finished tickets or pull requests, the item is reported as
        // settled. Dismissing it again, or its tickets closing later, is then
        // not new work.
        let mut settled = found.is_empty().then(|| {
            let mut settled = Finished::new(
                format!("settled:{}", thread.id.as_str()),
                "Thread marked settled".to_owned(),
            );
            settled.covers = tickets()
                .map(|ticket| ticket_evidence(&ticket.key))
                .collect();
            settled
        });
        for context in &thread.contexts {
            if let Context::Slack(slack) = &context.context
                && let Some(mut said) = said_in_slack(slack, start, settled_at)
                && self.is_new(&said)
            {
                if let Some(settled) = &settled {
                    said.covers.push(settled.evidence.clone());
                    said.covers.extend_from_slice(&settled.covers);
                }
                found.push(said);
            }
        }
        if found.is_empty()
            && let Some(settled) = settled.take()
            && self.is_new(&settled)
        {
            found.push(settled);
        }
        found
    }

    fn is_new(&self, finished: &Finished) -> bool {
        !self.reported.contains(&finished.evidence)
    }
}

fn is_my_merge(pr: &PullRequest) -> bool {
    pr.role == PrRole::Author && pr.state == PrState::Merged
}

fn pr_evidence(pr: &PullRequest, what: &str) -> String {
    format!("pr:{}#{} {what}", pr.repo, pr.number)
}

fn ticket_evidence(key: &TicketKey) -> String {
    format!("ticket:{key} done")
}

#[derive(Clone, Copy)]
enum ClosedOrReviewed {
    Closed,
    Reviewed,
}

impl ClosedOrReviewed {
    fn finish(self, pr: &PullRequest) -> Finished {
        match self {
            Self::Closed => Finished::new(
                pr_evidence(pr, "closed"),
                format!("My pull request was closed: {}", pr.title),
            ),
            Self::Reviewed => Finished::new(
                pr_evidence(pr, "reviewed"),
                format!("I reviewed someone else's pull request: {}", pr.title),
            ),
        }
    }
}

/// GitHub does not say here when the user reviewed, or when a pull request
/// closed, so its last change dates both
const fn closed_or_reviewed_kind(pr: &PullRequest) -> Option<ClosedOrReviewed> {
    match (pr.role, pr.state) {
        (PrRole::Author, PrState::Closed) => Some(ClosedOrReviewed::Closed),
        (PrRole::Reviewer { requested: false }, _) => Some(ClosedOrReviewed::Reviewed),
        _ => None,
    }
}

fn said_in_slack(slack: &SlackThread, start: Timestamp, end: Timestamp) -> Option<Finished> {
    let message = slack
        .messages
        .iter()
        .rev()
        .find(|message| start < message.at && message.at <= end)?;
    let speaker = if message.from_me { "I" } else { "Someone else" };
    Some(Finished::new(
        format!(
            "slack:{}/{} {}",
            slack.channel_id, slack.thread_ts, message.at
        ),
        format!("{speaker} wrote in Slack: {}", message.text),
    ))
}

pub enum MyWork {
    InProgress(String),
    UpNext(String),
}

pub fn my_work(context: &Context) -> Option<MyWork> {
    match context {
        Context::Ticket(ticket) => match ticket.category {
            StatusCategory::ToDo => Some(MyWork::UpNext(format!(
                "Assigned ticket: {}",
                ticket.summary
            ))),
            StatusCategory::InProgress => Some(MyWork::InProgress(format!(
                "Assigned ticket: {}",
                ticket.summary
            ))),
            StatusCategory::Done => None,
        },
        Context::PullRequest(pr) if matches!(pr.state, PrState::Draft | PrState::Open) => {
            match pr.role {
                PrRole::Author => Some(MyWork::InProgress(format!(
                    "My open pull request: {}",
                    pr.title
                ))),
                PrRole::Reviewer { requested: true } => Some(MyWork::UpNext(format!(
                    "Review requested on someone else's pull request: {}",
                    pr.title,
                ))),
                PrRole::Reviewer { requested: false } => None,
            }
        }
        _ => None,
    }
}

pub fn awaited_detail(awaited: &Awaited<'_>, now: Timestamp) -> String {
    let Some(context) = awaited.context else {
        return "Waiting on someone else's next move".to_owned();
    };
    match (context, awaited.kind) {
        (Context::PullRequest(pr), AwaitedKind::Review) => {
            format!("My pull request is pending review: {}", pr.title)
        }
        (Context::PullRequest(pr), AwaitedKind::Move)
            if pr.role == (PrRole::Reviewer { requested: false }) =>
        {
            format!(
                "Waiting on the author of a pull request I reviewed: {}",
                pr.title
            )
        }
        (Context::PullRequest(pr), _) => format!("Waiting on a pull request: {}", pr.title),
        (Context::Ticket(ticket), AwaitedKind::Reply) => {
            format!("Waiting for a reply on a ticket: {}", ticket.summary)
        }
        (Context::Ticket(ticket), _) => format!(
            "Someone else has the next step on a ticket with status {}: {}",
            ticket.status, ticket.summary,
        ),
        (Context::Slack(slack), _) => slack
            .messages
            .iter()
            .rev()
            .find(|message| message.at <= now)
            .map_or_else(
                || "Waiting on a Slack conversation".to_owned(),
                |message| format!("Waiting on Slack. Latest message: {}", message.text),
            ),
        (Context::Note(_), _) => "Waiting on someone else's next move".to_owned(),
    }
}

/// A ticket that blocks one of the thread's tickets and is not done
pub fn blocking_detail(link: &TicketLink) -> String {
    let other = &link.other;
    match (other.summary.is_empty(), other.status.is_empty()) {
        (false, false) => format!(
            "Blocked by another ticket with status {}: {}",
            other.status, other.summary
        ),
        (false, true) => format!("Blocked by another ticket: {}", other.summary),
        (true, false) => format!("Blocked by another ticket with status {}", other.status),
        (true, true) => "Blocked by another ticket".to_owned(),
    }
}

#[cfg(test)]
mod tests;
