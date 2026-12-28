use crate::{
    domain::{
        Action, Context, PrRole, PrState, PullRequest, ReviewerChange, Staging, StatusCategory,
        Thread, ThreadId, Ticket,
    },
    engine::{Input, stacks::StackActions},
};
use jiff::Timestamp;
use std::{collections::HashSet, fmt::Write};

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
    flags: u16,
    pub(super) merged_at: Option<Timestamp>,
}

impl AuthoredPrSummary {
    const ANY: u16 = 1 << 0;
    const HAS_OPEN_PR: u16 = 1 << 1;
    const HAS_OPEN_NON_DRAFT: u16 = 1 << 2;
    const HAS_NON_MERGED: u16 = 1 << 3;
    const HAS_UNFINISHED: u16 = 1 << 4;
    const STAGING_PENDING: u16 = 1 << 5;
    const STAGING_DEPLOYED: u16 = 1 << 6;
    const HAS_MERGED: u16 = 1 << 7;
    const HAS_DRAFT: u16 = 1 << 8;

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
                    summary.flags |= Self::HAS_OPEN_PR
                        | Self::HAS_DRAFT
                        | Self::HAS_NON_MERGED
                        | Self::HAS_UNFINISHED;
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

    const fn has(&self, flag: u16) -> bool {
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

    pub(super) const fn has_draft(&self) -> bool {
        self.has(Self::HAS_DRAFT)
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

impl TicketStep {
    /// The transition the user applies, and those the sync service applies
    pub(super) fn into_actions(self) -> (Option<Action>, Vec<Action>) {
        match self {
            Self::Manual(action) => (Some(action), Vec::new()),
            Self::Automatic(action) => (None, vec![action]),
            Self::Waiting | Self::None => (None, Vec::new()),
        }
    }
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
    share_stacks: &StackActions<'_>,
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

/// What finishes each of the user's drafts: its whole stack in one go while
/// none of it is shared, and the draft alone
pub(super) fn ready_actions(
    contexts: &[&Context],
    authored: &AuthoredPrSummary,
    ready_stacks: &StackActions<'_>,
    shared_for_review: &HashSet<ThreadId>,
    key_buf: &mut String,
) -> Vec<Action> {
    if !authored.has_draft() {
        return Vec::new();
    }
    let mut actions = Vec::new();
    for context in contexts {
        let Context::PullRequest(pr) = context else {
            continue;
        };
        if pr.role != PrRole::Author || pr.state != PrState::Draft {
            continue;
        }
        if let Some(stack) = ready_stacks.get(&(pr.repo.as_str(), pr.number))
            && !actions.contains(stack)
        {
            actions.push(stack.clone());
        }
        actions.push(Action::MarkReady {
            repo: pr.repo.clone(),
            numbers: vec![pr.number],
            share: !is_shared(pr, shared_for_review, key_buf),
            reviewers: ReviewerChange::default(),
        });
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

fn is_shared(pr: &PullRequest, shared: &HashSet<ThreadId>, key_buf: &mut String) -> bool {
    if shared.is_empty() {
        return false;
    }
    key_buf.clear();
    let _ = write!(key_buf, "pr:{}#{}", pr.repo, pr.number);
    key_buf.make_ascii_lowercase();
    shared.contains(key_buf.as_str())
}

fn share_for_review(
    pr: &PullRequest,
    shared: &HashSet<ThreadId>,
    key_buf: &mut String,
) -> Option<Action> {
    if pr.state != PrState::Open || is_shared(pr, shared, key_buf) {
        return None;
    }
    Some(Action::ShareForReview {
        repo: pr.repo.clone(),
        number: pr.number,
    })
}

#[cfg(test)]
mod tests {
    use crate::{
        domain::{
            Action, Context,
            PrRole::{Author, Reviewer},
            PrState::{self, Closed, Draft, Merged, Open},
            PullRequest, ReadState, ReviewerChange, Staging, StatusCategory, ThreadId, ThreadState,
            TicketKey, Turn,
        },
        engine::{
            Input, WorkflowConfig, build_threads,
            tests::{
                MERGED_AT, marked_thread, merged_pr, pr, single_thread, ticket, ticket_thread,
                time, tower_key,
            },
        },
        fixtures::builders,
    };
    use claims::assert_some;
    use rstest::rstest;
    use std::collections::{HashMap, HashSet};

    /// Open authored PR `number` from `head` into `base`, about ticket `key`
    fn stacked(number: u64, head: &str, base: &str, key: &str) -> Context {
        Context::PullRequest(PullRequest {
            head_branch: head.to_owned(),
            base_branch: base.to_owned(),
            ticket: TicketKey::parse(key),
            ..pr(number, Author, Open)
        })
    }

    fn share(number: u64) -> Action {
        Action::ShareForReview {
            repo: "example/blocks".to_owned(),
            number,
        }
    }

    #[rstest]
    #[case::unshared(&[], vec![("ticket:TWR-17", vec![1, 2]), ("ticket:TWR-18", vec![1, 2])], Vec::new())]
    #[case::bottom_shared(&[1], Vec::new(), vec![("ticket:TWR-18", share(2))])]
    #[case::top_shared(&[2], Vec::new(), vec![("ticket:TWR-17", share(1))])]
    fn a_stack_shares_as_one_from_each_thread_until_a_member_is_shared(
        #[case] shared: &[u64],
        #[case] expected_stacks: Vec<(&str, Vec<u64>)>,
        #[case] expected_singles: Vec<(&str, Action)>,
    ) {
        let contexts = [
            stacked(2, "top", "bottom", "TWR-18"),
            stacked(1, "bottom", "main", "TWR-17"),
        ];
        let shared = shared
            .iter()
            .map(|&number| ThreadId::for_pull_request("example/blocks", number))
            .collect();
        let threads = build_threads(
            &Input {
                contexts: &contexts,
                marks: &HashMap::new(),
                waits: &HashMap::new(),
                context_marks: &HashMap::new(),
                shared_for_review: &shared,
                jira_projects: &["TWR"],
                workflow: &WorkflowConfig::default(),
                auto_transitions: &HashMap::new(),
                auto_settle_on_merge: true,
                placements: &HashMap::new(),
                reads: &ReadState::default(),
            },
            time(20),
        );
        let mut stacks = Vec::new();
        let mut singles = Vec::new();
        for thread in &threads {
            for action in &thread.actions {
                match action {
                    Action::ShareStack { repo, numbers } => {
                        assert_eq!(repo, "example/blocks");
                        stacks.push((thread.id.as_str(), numbers.clone()));
                    }
                    other => singles.push((thread.id.as_str(), other.clone())),
                }
            }
        }
        stacks.sort_unstable();
        singles.sort_unstable_by(|a, b| a.0.cmp(b.0));
        assert_eq!(stacks, expected_stacks);
        assert_eq!(singles, expected_singles);
    }

    #[test]
    fn a_stack_within_one_thread_is_offered_once() {
        let contexts = [
            stacked(1, "bottom", "main", "TWR-17"),
            stacked(2, "middle", "bottom", "TWR-17"),
            stacked(3, "top", "middle", "TWR-17"),
        ];
        let thread = marked_thread(&contexts, &[]);
        assert_eq!(
            thread.actions,
            [Action::ShareStack {
                repo: "example/blocks".to_owned(),
                numbers: vec![1, 2, 3],
            }]
        );
    }

    #[rstest]
    #[case::open(Open)]
    #[case::draft(Draft)]
    fn a_shared_pull_request_counts_however_its_repository_is_spelled(#[case] state: PrState) {
        let contexts = [("bottom", "main"), ("top", "bottom")]
            .into_iter()
            .zip(1..)
            .map(|((head, base), number)| {
                Context::PullRequest(PullRequest {
                    repo: "Example/Blocks".to_owned(),
                    head_branch: head.to_owned(),
                    base_branch: base.to_owned(),
                    ticket: Some(tower_key()),
                    ..pr(number, Author, state)
                })
            })
            .collect::<Vec<_>>();
        let shared = HashSet::from([ThreadId::for_shared_pull_request("example/BLOCKS", 1)]);
        let thread = single_thread(&contexts, &shared, None);

        let repo = || "Example/Blocks".to_owned();
        let ready = |number, share| Action::MarkReady {
            repo: repo(),
            numbers: vec![number],
            share,
            reviewers: ReviewerChange::default(),
        };
        let (actions, offers) = match state {
            Draft => (Vec::new(), vec![ready(1, false), ready(2, true)]),
            _ => (
                vec![Action::ShareForReview {
                    repo: repo(),
                    number: 2,
                }],
                Vec::new(),
            ),
        };
        assert_eq!(thread.actions, actions);
        assert_eq!(thread.ready, offers);
    }

    #[rstest]
    #[case::not_shared(false)]
    #[case::shared_before_it_became_a_draft(true)]
    fn a_draft_offers_to_finish_it_without_asking(#[case] shared: bool) {
        let draft = pr(1, Author, Draft);
        let reviewed = pr(2, Reviewer { requested: false }, Draft);
        let shared_ids = shared
            .then(|| ThreadId::for_pull_request(&draft.repo, 1))
            .into_iter()
            .collect();
        let thread = single_thread(&[Context::PullRequest(draft)], &shared_ids, None);
        assert_eq!(
            thread.ready,
            [Action::MarkReady {
                repo: "example/blocks".to_owned(),
                numbers: vec![1],
                share: !shared,
                reviewers: ReviewerChange::default(),
            }]
        );
        assert_eq!(thread.actions, []);

        let theirs = single_thread(&[Context::PullRequest(reviewed)], &shared_ids, None);
        assert_eq!(theirs.ready, []);
    }

    #[rstest]
    #[case::backlog(StatusCategory::ToDo, "Queued", &[], Turn::New, None)]
    #[case::in_progress(StatusCategory::InProgress, "Building", &[], Turn::Mine, None)]
    #[case::done(StatusCategory::Done, "Done", &[], Turn::Done, None)]
    #[case::draft(StatusCategory::InProgress, "Building", &[Draft], Turn::Theirs, None)]
    #[case::needs_review_status(StatusCategory::InProgress, "Building", &[Open], Turn::Mine, Some("In review"))]
    #[case::already_in_review(StatusCategory::InProgress, "In review", &[Open], Turn::Theirs, None)]
    #[case::follow_up_in_qa(StatusCategory::InProgress, "QA", &[Merged, Open], Turn::Theirs, None)]
    #[case::backlog_open_pr(StatusCategory::ToDo, "Queued", &[Open], Turn::Theirs, None)]
    #[case::one_closed_unmerged(StatusCategory::InProgress, "In review", &[Merged, Closed], Turn::Mine, None)]
    #[case::all_merged(StatusCategory::InProgress, "In review", &[Merged, Merged], Turn::Mine, Some("QA"))]
    #[case::already_in_qa(StatusCategory::InProgress, "QA", &[Merged], Turn::Theirs, None)]
    #[case::past_qa(StatusCategory::InProgress, "Ready for production", &[Merged], Turn::Theirs, None)]
    #[case::follow_up_past_qa(StatusCategory::InProgress, "Ready for production", &[Merged, Open], Turn::Theirs, None)]
    #[case::sent_back_from_qa(StatusCategory::InProgress, "In progress", &[Merged], Turn::Mine, Some("QA"))]
    #[case::backlog_merged(StatusCategory::ToDo, "Queued", &[Merged], Turn::Mine, Some("QA"))]
    #[case::done_merged(StatusCategory::Done, "Done", &[Merged], Turn::Done, None)]
    fn derives_ticket_turn_and_transition(
        #[case] category: StatusCategory,
        #[case] status: &str,
        #[case] authored_prs: &[PrState],
        #[case] expected_turn: Turn,
        #[case] expected_status: Option<&str>,
    ) {
        let key = assert_some!(TicketKey::parse("TWR-17"));
        let mut contexts = vec![ticket(&key, status, category)];
        let mut reviewer_pr = pr(1, Reviewer { requested: false }, Open);
        reviewer_pr.ticket = Some(key.clone());
        contexts.push(Context::PullRequest(reviewer_pr));
        let mut shared = HashSet::new();
        for (number, &state) in (2..).zip(authored_prs) {
            let mut authored_pr = pr(number, Author, state);
            authored_pr.ticket = Some(key.clone());
            shared.insert(ThreadId::for_pull_request(&authored_pr.repo, number));
            contexts.push(Context::PullRequest(authored_pr));
        }

        let thread = single_thread(&contexts, &shared, None);
        assert_eq!(thread.contexts[0].turn, expected_turn);
        assert_eq!(
            thread.actions,
            expected_status
                .map(|status| Action::TransitionTicket {
                    key,
                    to_status: status.to_owned(),
                })
                .into_iter()
                .collect::<Vec<_>>()
        );
    }

    #[rstest]
    #[case::review(Open, "Building", "Peer review")]
    #[case::after_merge(Merged, "Peer review", "Verify")]
    fn honors_configured_status_names(
        #[case] state: PrState,
        #[case] status: &str,
        #[case] expected_status: &str,
    ) {
        let key = assert_some!(TicketKey::parse("TWR-17"));
        let ticket = ticket(&key, status, StatusCategory::InProgress);
        let mut authored = pr(1, Author, state);
        authored.ticket = Some(key.clone());
        let threads = build_threads(
            &Input {
                contexts: &[ticket, Context::PullRequest(authored)],
                marks: &HashMap::new(),
                waits: &HashMap::new(),
                context_marks: &HashMap::new(),
                shared_for_review: &HashSet::from([ThreadId::for_pull_request(
                    "example/blocks",
                    1,
                )]),
                jira_projects: &["TWR"],
                workflow: &WorkflowConfig {
                    review_status: "Peer review".to_owned(),
                    after_merge_status: "Verify".to_owned(),
                    start_status: "In Progress".to_owned(),
                },
                auto_transitions: &HashMap::new(),
                auto_settle_on_merge: true,
                placements: &HashMap::new(),
                reads: &ReadState::default(),
            },
            time(20),
        );
        assert_eq!(
            threads[0].actions,
            [Action::TransitionTicket {
                key,
                to_status: expected_status.to_owned()
            }]
        );
    }

    #[derive(Debug, Clone, Copy)]
    enum Move {
        Nothing,
        Manual,
        Automatic,
    }

    #[rstest]
    #[case::deployed_and_pending(&[Staging::Deployed, Staging::Pending], None, Move::Nothing, Turn::Theirs, ThreadState::Waiting)]
    #[case::deployed_and_untracked(&[Staging::Untracked, Staging::Deployed], None, Move::Automatic, Turn::Theirs, ThreadState::Waiting)]
    #[case::earlier_merge_attempted(&[Staging::Deployed], Some(MERGED_AT - 1), Move::Automatic, Turn::Theirs, ThreadState::Waiting)]
    #[case::attempt_recorded(&[Staging::Deployed], Some(MERGED_AT), Move::Manual, Turn::Mine, ThreadState::Inbox)]
    #[case::untracked(&[Staging::Untracked], None, Move::Manual, Turn::Mine, ThreadState::Inbox)]
    fn moves_merged_tickets_once_staged(
        #[case] staging: &[Staging],
        #[case] attempted: Option<i64>,
        #[case] expected_move: Move,
        #[case] expected_turn: Turn,
        #[case] expected_state: ThreadState,
    ) {
        let mut contexts = vec![ticket(
            &tower_key(),
            "In review",
            StatusCategory::InProgress,
        )];
        contexts.extend(
            (1..)
                .zip(staging)
                .map(|(number, &staging)| merged_pr(number, staging)),
        );

        let thread = ticket_thread(&contexts, None, attempted, true);
        let to_qa = vec![Action::TransitionTicket {
            key: tower_key(),
            to_status: "QA".to_owned(),
        }];
        let (manual, automatic) = match expected_move {
            Move::Nothing => (Vec::new(), Vec::new()),
            Move::Manual => (to_qa, Vec::new()),
            Move::Automatic => (Vec::new(), to_qa),
        };
        assert_eq!(thread.actions, manual);
        assert_eq!(thread.automatic, automatic);
        assert_eq!(thread.contexts[0].turn, expected_turn);
        assert_eq!(thread.state, expected_state);
    }

    #[rstest]
    #[case::in_qa("QA", MERGED_AT + 6, Turn::Theirs, ThreadState::Settled { at: time(MERGED_AT) })]
    #[case::past_qa("Ready for production", MERGED_AT + 6, Turn::Theirs, ThreadState::Settled { at: time(MERGED_AT) })]
    #[case::sent_back("In progress", MERGED_AT + 6, Turn::Mine, ThreadState::Inbox)]
    #[case::untouched_since_before_the_merge("In progress", MERGED_AT - 6, Turn::Mine, ThreadState::Inbox)]
    fn an_item_settles_only_once_its_second_ticket_is_past_review(
        #[case] status: &str,
        #[case] updated_at: i64,
        #[case] expected_turn: Turn,
        #[case] expected_state: ThreadState,
    ) {
        let second = builders::ticket(
            &assert_some!(TicketKey::parse("TWR-18")),
            "Paint the tower",
            (status, StatusCategory::InProgress),
            time(updated_at),
        );
        let contexts = [
            ticket(&tower_key(), "Done", StatusCategory::Done),
            merged_pr(1, Staging::Deployed),
            second.clone(),
        ];
        let thread = ticket_thread(&contexts, None, None, true);
        let entry = assert_some!(thread.contexts.iter().find(|entry| entry.context == second));
        assert_eq!(entry.turn, expected_turn);
        assert_eq!(thread.state, expected_state);
        assert_eq!(thread.actions, []);
        assert_eq!(thread.automatic, []);
    }
}
