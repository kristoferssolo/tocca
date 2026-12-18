use crate::{
    domain::{
        Action, Context, PrRole, PrState, PullRequest, Staging, StatusCategory, Thread, ThreadId,
        Ticket,
    },
    engine::Input,
};
use jiff::Timestamp;
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
};

#[cfg(test)]
mod tests;

/// Jira status names used by the transition actions
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowConfig {
    pub review_status: String,
    pub after_merge_status: String,
    /// Where Start moves a ticket that is still to do
    pub start_status: String,
}

impl Default for WorkflowConfig {
    fn default() -> Self {
        Self {
            review_status: "In review".to_owned(),
            after_merge_status: "QA".to_owned(),
            start_status: "In Progress".to_owned(),
        }
    }
}

impl WorkflowConfig {
    /// Whether `ticket`, in a thread with the `authored` pull requests, has
    /// moved past review: it is in the after-merge status, or one of them
    /// merged and it is in progress in a status not configured here, such as
    /// `Ready for production`
    pub(super) fn is_past_review(&self, ticket: &Ticket, authored: &AuthoredPrSummary) -> bool {
        authored.any() && same_status(&ticket.status, &self.after_merge_status)
            || authored.any_merged()
                && ticket.category == StatusCategory::InProgress
                && !same_status(&ticket.status, &self.start_status)
                && !same_status(&ticket.status, &self.review_status)
    }
}

/// Ignores case, as choosing a Jira transition does
fn same_status(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        a.to_lowercase() == b.to_lowercase()
    }
}

#[derive(Default)]
pub(super) struct AuthoredPrSummary {
    flags: u8,
    pub(super) merged_at: Option<Timestamp>,
}

impl AuthoredPrSummary {
    const ANY: u8 = 1 << 0;
    const HAS_OPEN_PR: u8 = 1 << 1;
    const HAS_OPEN_NON_DRAFT: u8 = 1 << 2;
    const HAS_NON_MERGED: u8 = 1 << 3;
    const HAS_UNFINISHED: u8 = 1 << 4;
    const STAGING_PENDING: u8 = 1 << 5;
    const STAGING_DEPLOYED: u8 = 1 << 6;
    const HAS_MERGED: u8 = 1 << 7;

    pub(super) fn of(contexts: &[&Context]) -> Self {
        let mut summary = Self::default();
        for context in contexts {
            let Context::PullRequest(pr) = context else {
                continue;
            };
            if pr.role != PrRole::Author {
                continue;
            }
            summary.flags |= Self::ANY;
            match pr.state {
                PrState::Draft => {
                    summary.flags |=
                        Self::HAS_OPEN_PR | Self::HAS_NON_MERGED | Self::HAS_UNFINISHED;
                }
                PrState::Open => {
                    summary.flags |= Self::HAS_OPEN_PR
                        | Self::HAS_OPEN_NON_DRAFT
                        | Self::HAS_NON_MERGED
                        | Self::HAS_UNFINISHED;
                }
                PrState::Merged => {
                    summary.flags |= Self::HAS_MERGED;
                    if let Some(merged_at) = pr.merged_at {
                        summary.merged_at = Some(
                            summary
                                .merged_at
                                .map_or(merged_at, |latest| latest.max(merged_at)),
                        );
                    }
                }
                PrState::Closed => {
                    summary.flags |= Self::HAS_NON_MERGED;
                }
            }
            match pr.staging {
                Staging::Pending => summary.flags |= Self::STAGING_PENDING,
                Staging::Deployed => summary.flags |= Self::STAGING_DEPLOYED,
                Staging::Untracked => {}
            }
        }
        summary
    }

    const fn has(&self, flag: u8) -> bool {
        (self.flags & flag) != 0
    }

    pub(super) const fn any(&self) -> bool {
        self.has(Self::ANY)
    }

    pub(super) const fn has_open_pr(&self) -> bool {
        self.has(Self::HAS_OPEN_PR)
    }

    pub(super) const fn has_open_non_draft(&self) -> bool {
        self.has(Self::HAS_OPEN_NON_DRAFT)
    }

    pub(super) const fn any_merged(&self) -> bool {
        self.has(Self::HAS_MERGED)
    }

    pub(super) const fn all_merged(&self) -> bool {
        !self.has(Self::HAS_NON_MERGED)
    }

    pub(super) const fn all_finished(&self) -> bool {
        !self.has(Self::HAS_UNFINISHED)
    }

    pub(super) const fn any_staging_pending(&self) -> bool {
        self.has(Self::STAGING_PENDING)
    }

    pub(super) const fn any_staging_deployed(&self) -> bool {
        self.has(Self::STAGING_DEPLOYED)
    }
}

/// What a ticket's status needs, given its authored pull requests
pub(super) enum TicketStep {
    None,
    /// The user applies this transition
    Manual(Action),
    /// The sync service applies this transition
    Automatic(Action),
    /// Someone else moves next: staging, QA, or an automatic transition
    Waiting,
}

/// The latest merge among a thread's authored pull requests, which its
/// automatic transitions cover
#[must_use]
pub fn latest_merge(thread: &Thread) -> Option<Timestamp> {
    thread
        .contexts
        .iter()
        .filter_map(|context| match &context.context {
            Context::PullRequest(pr)
                if pr.role == PrRole::Author && pr.state == PrState::Merged =>
            {
                pr.merged_at
            }
            _ => None,
        })
        .max()
}

pub(super) fn collect_thread_actions(
    contexts: &[&Context],
    authored: &AuthoredPrSummary,
    manual: Option<Action>,
    share_stacks: &HashMap<(&str, u64), Action>,
    shared_for_review: &HashSet<ThreadId>,
    key_buf: &mut String,
) -> Vec<Action> {
    let mut actions = manual.into_iter().collect::<Vec<_>>();
    if !authored.has_open_non_draft() {
        return actions;
    }
    for context in contexts {
        let Context::PullRequest(pr) = context else {
            continue;
        };
        if pr.role != PrRole::Author {
            continue;
        }
        if let Some(stack) = share_stacks.get(&(pr.repo.as_str(), pr.number)) {
            if !actions.contains(stack) {
                actions.push(stack.clone());
            }
        } else if let Some(action) = share_for_review(pr, shared_for_review, key_buf) {
            actions.push(action);
        }
    }
    actions
}

pub(super) fn ticket_step(
    ticket: &Ticket,
    authored: &AuthoredPrSummary,
    input: &Input<'_>,
) -> TicketStep {
    let workflow = input.workflow;
    let transition = |to_status: &String| Action::TransitionTicket {
        key: ticket.key.clone(),
        to_status: to_status.clone(),
    };
    if ticket.category == StatusCategory::Done || !authored.any() {
        return TicketStep::None;
    }
    // A ticket already past review never moves back
    if workflow.is_past_review(ticket, authored) {
        return TicketStep::Waiting;
    }
    if ticket.category == StatusCategory::InProgress
        && !same_status(&ticket.status, &workflow.review_status)
        && authored.has_open_non_draft()
    {
        return TicketStep::Manual(transition(&workflow.review_status));
    }
    if !authored.all_merged() {
        return TicketStep::None;
    }
    if authored.any_staging_pending() {
        return TicketStep::Waiting;
    }

    let attempted = |latest| {
        input
            .auto_transitions
            .get(&ticket.key)
            .is_some_and(|&attempted| attempted >= latest)
    };
    let action = transition(&workflow.after_merge_status);
    match authored.merged_at {
        Some(latest) if authored.any_staging_deployed() && !attempted(latest) => {
            TicketStep::Automatic(action)
        }
        _ => TicketStep::Manual(action),
    }
}

fn share_for_review(
    pr: &PullRequest,
    shared: &HashSet<ThreadId>,
    key_buf: &mut String,
) -> Option<Action> {
    if pr.state != PrState::Open {
        return None;
    }
    if !shared.is_empty() {
        key_buf.clear();
        let _ = write!(key_buf, "pr:{}#{}", pr.repo, pr.number);
        if shared.contains(key_buf.as_str()) {
            return None;
        }
    }
    Some(Action::ShareForReview {
        repo: pr.repo.clone(),
        number: pr.number,
    })
}
