//! Work items the user put in Waiting by hand, and the questions that
//! suggest doing so. The rules are in the [`crate::engine`] docs.

use crate::domain::{
    Action, Checks, Context, PrRole, PrState, ReviewDecision, StatusCategory, ThreadContext,
    ThreadState, Turn, Wait, Waiting,
};
use jiff::Timestamp;
use std::fmt::Write;

/// Visits each wait signal of `(contexts, actions)` in `buf`, stopping early
/// and returning `false` as soon as `visit` returns `false`.
fn for_each_signal(
    contexts: &[ThreadContext],
    actions: &[Action],
    buf: &mut String,
    mut visit: impl FnMut(&str) -> bool,
) -> bool {
    for entry in contexts {
        let mut key_len = None;
        let mut check = |kind: &str| {
            let prefix_len = *key_len.get_or_insert_with(|| {
                entry.context.write_key(buf);
                buf.len()
            });
            buf.truncate(prefix_len);
            buf.push(' ');
            buf.push_str(kind);
            visit(buf.as_str())
        };
        let keep = match entry.turn {
            Turn::Mine => check("mine"),
            Turn::New => check("new"),
            Turn::Theirs | Turn::Done => true,
        };
        if !keep {
            return false;
        }
        let Context::PullRequest(pr) = &entry.context else {
            continue;
        };
        if pr.role != PrRole::Author || !matches!(pr.state, PrState::Draft | PrState::Open) {
            continue;
        }
        if pr.checks == Checks::Failing && !check("checks failing") {
            return false;
        }
        let keep = match pr.review {
            ReviewDecision::Approved => check("approved"),
            ReviewDecision::ChangesRequested => check("changes requested"),
            ReviewDecision::Pending => true,
        };
        if !keep {
            return false;
        }
    }
    for action in actions {
        buf.clear();
        match action {
            Action::TransitionTicket { key, to_status } => {
                let _ = write!(buf, "move {key} to {to_status}");
            }
            Action::ShareForReview { repo, number } => {
                let _ = write!(buf, "share {repo}#{number}");
            }
            Action::ShareStack { repo, numbers } => write_numbered(buf, "share", repo, numbers),
            Action::MarkReady { repo, numbers, .. } => write_numbered(buf, "ready", repo, numbers),
            Action::ChangeReviewers { repo, number, .. } => {
                let _ = write!(buf, "reviewers {repo}#{number}");
            }
        }
        if !visit(buf.as_str()) {
            return false;
        }
    }
    true
}

/// What asks the user in a work item, sorted, for [`Wait::baseline`].
///
/// One entry each for a context that is the user's move or a new ask, an
/// open authored pull request's failing checks or review decision, and a
/// one-click fix. A wait keeps the list from when it was set, and an entry
/// missing from it ends the wait.
#[must_use]
pub fn wait_signals(contexts: &[ThreadContext], actions: &[Action]) -> Vec<String> {
    let mut signals = Vec::new();
    let mut buf = String::new();
    for_each_signal(contexts, actions, &mut buf, |signal| {
        signals.push(signal.to_owned());
        true
    });
    signals.sort_unstable();
    signals.dedup();
    signals
}

/// Writes `verb owner/name#1,2` into `out`
fn write_numbered(out: &mut String, verb: &str, repo: &str, numbers: &[u64]) {
    let _ = write!(out, "{verb} {repo}#");
    for (index, number) in numbers.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        let _ = write!(out, "{number}");
    }
}

/// The state of a thread whose derived state is `derived`, given the wait the
/// user set on it without a snooze or settle mark, and that wait if it holds.
/// Settling outranks a wait.
pub(super) fn with_wait(
    derived: ThreadState,
    wait: Option<&Wait>,
    contexts: &[ThreadContext],
    actions: &[Action],
    latest_others: Option<Timestamp>,
    now: Timestamp,
    buf: &mut String,
) -> (ThreadState, Option<Waiting>) {
    let waiting = wait
        .filter(|wait| {
            !matches!(derived, ThreadState::Settled { .. })
                && wait_holds(wait, contexts, actions, latest_others, buf)
        })
        .map(|wait| Waiting {
            at: wait.at,
            remind_at: wait.remind_at,
        });
    let state = match waiting {
        Some(Waiting {
            remind_at: Some(remind_at),
            ..
        }) if remind_at <= now => ThreadState::Inbox,
        Some(_) => ThreadState::Waiting,
        None => derived,
    };
    (state, waiting)
}

/// Whether `wait` still holds: nobody else wrote or reviewed in the item
/// since it was set, and nothing asks the user that did not then
fn wait_holds(
    wait: &Wait,
    contexts: &[ThreadContext],
    actions: &[Action],
    latest_others: Option<Timestamp>,
    buf: &mut String,
) -> bool {
    let answered = latest_others.is_some_and(|activity| activity > wait.at);
    !answered
        && for_each_signal(contexts, actions, buf, |signal| {
            wait.baseline.iter().any(|known| known == signal)
        })
}

/// When the user asked the question that suggests Waiting, if one does: the
/// item asks nothing of the user beyond its own ongoing work, and the user's
/// latest message in a conversation is its last word, ends in a question
/// mark, and is newer than anything someone else wrote in the item
pub(super) fn unanswered_question(
    contexts: &[ThreadContext],
    latest_others: Option<Timestamp>,
) -> Option<Timestamp> {
    let only_own_work = contexts.iter().all(|entry| {
        entry.ask.is_none()
            && match entry.turn {
                Turn::Mine => entry.manual.is_none() && is_own_work(&entry.context),
                Turn::New => false,
                Turn::Theirs | Turn::Done => true,
            }
    });
    if !only_own_work {
        return None;
    }
    let asked = contexts
        .iter()
        .filter_map(|entry| entry.context.open_question())
        .map(|message| message.at)
        .max()?;
    let answered = latest_others.is_some_and(|activity| activity >= asked);
    (!answered).then_some(asked)
}

/// Whether `context` is the user's move only for their own ongoing work: an
/// in-progress ticket, or a draft pull request nobody has reviewed and whose
/// checks pass
fn is_own_work(context: &Context) -> bool {
    match context {
        Context::Ticket(ticket) => ticket.category == StatusCategory::InProgress,
        Context::PullRequest(pr) => {
            pr.state == PrState::Draft
                && pr.unanswered.is_empty()
                && pr.checks != Checks::Failing
                && pr.review == ReviewDecision::Pending
        }
        Context::Slack(_) | Context::Note(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{
            ChannelKind, Mark, Message, PullRequest, ReviewerChange, SlackThread, Thread, ThreadId,
            Ticket, TicketKey,
        },
        engine::{Input, ReadState, WorkflowConfig, build_threads},
        fixtures::builders,
    };
    use claims::{assert_ok, assert_some};
    use rstest::rstest;
    use std::collections::{HashMap, HashSet};

    fn at(second: i64) -> Timestamp {
        assert_ok!(Timestamp::from_second(second))
    }

    fn key() -> TicketKey {
        assert_some!(TicketKey::parse("INV-7"))
    }

    fn said(from_me: bool, second: i64, text: &str) -> Message {
        let author = if from_me {
            builders::me()
        } else {
            builders::person("dana", "Dana")
        };
        builders::message(&author, text, at(second))
    }

    fn slack(messages: Vec<Message>) -> Context {
        Context::Slack(SlackThread {
            channel_id: "C-INVOICES".to_owned(),
            thread_ts: "1.0".to_owned(),
            ..builders::slack("invoicing", ChannelKind::Channel, messages, Some(key()))
        })
    }

    fn draft_pr() -> PullRequest {
        PullRequest {
            repo: "example/ledger".to_owned(),
            state: PrState::Draft,
            ticket: Some(key()),
            ..builders::pull_request(
                ("ledger", 12),
                "INV-7: Round invoice totals",
                builders::me(),
                at(10),
            )
        }
    }

    fn analysis_ticket(category: StatusCategory) -> Ticket {
        assert_some!(match builders::ticket(
            &key(),
            "Analyse March invoice drift",
            ("In Progress", category),
            at(10),
        ) {
            Context::Ticket(ticket) => Some(ticket),
            _ => None,
        })
    }

    /// A draft pull request that waits on a colleague's answer in Slack
    fn draft_scenario() -> Vec<Context> {
        vec![
            Context::PullRequest(draft_pr()),
            slack(vec![said(true, 20, "Should the totals include VAT?")]),
        ]
    }

    /// An in-progress analysis ticket that waits on a colleague's export
    fn analysis_scenario() -> Vec<Context> {
        vec![
            Context::Ticket(analysis_ticket(StatusCategory::InProgress)),
            slack(vec![
                said(false, 15, "The March numbers look off"),
                said(true, 20, "Could you export the March ledger for me?"),
            ]),
        ]
    }

    fn build(
        contexts: &[Context],
        marks: &HashMap<ThreadId, Mark>,
        waits: &HashMap<ThreadId, Wait>,
        now: i64,
    ) -> Thread {
        let threads = build_threads(
            &Input {
                contexts,
                marks,
                waits,
                context_marks: &HashMap::new(),
                shared_for_review: &HashSet::new(),
                jira_projects: &["INV"],
                workflow: &WorkflowConfig::default(),
                auto_transitions: &HashMap::new(),
                auto_settle_on_merge: true,
                placements: &HashMap::new(),
                reads: &ReadState::default(),
            },
            at(now),
        );
        assert_eq!(threads.len(), 1);
        assert_some!(threads.into_iter().next())
    }

    fn unwaited(contexts: &[Context], now: i64) -> Thread {
        build(contexts, &HashMap::new(), &HashMap::new(), now)
    }

    /// The wait the sync service sets on `contexts` at second 30
    fn waits_for(contexts: &[Context], remind_at: Option<i64>) -> HashMap<ThreadId, Wait> {
        let thread = unwaited(contexts, 30);
        let wait = Wait {
            at: at(30),
            remind_at: remind_at.map(at),
            baseline: wait_signals(&thread.contexts, &thread.actions),
        };
        HashMap::from([(thread.id, wait)])
    }

    fn waited(before: &[Context], after: &[Context], remind_at: Option<i64>, now: i64) -> Thread {
        build(after, &HashMap::new(), &waits_for(before, remind_at), now)
    }

    fn with_slack(mut contexts: Vec<Context>, message: &Message) -> Vec<Context> {
        for context in &mut contexts {
            if let Context::Slack(slack) = context {
                slack.messages.push(message.clone());
            }
        }
        contexts
    }

    fn with_pr(mut contexts: Vec<Context>, change: impl Fn(&mut PullRequest)) -> Vec<Context> {
        for context in &mut contexts {
            if let Context::PullRequest(pr) = context {
                change(pr);
            }
        }
        contexts
    }

    #[rstest]
    #[case::draft_pr(draft_scenario())]
    #[case::analysis_ticket(analysis_scenario())]
    fn an_unanswered_question_suggests_waiting(#[case] contexts: Vec<Context>) {
        let thread = unwaited(&contexts, 30);
        assert_eq!(thread.state, ThreadState::Inbox);
        assert_eq!(thread.asked, Some(at(20)));
    }

    // Stored waits hold these strings, so a changed one would end them
    #[rstest]
    #[case::own_draft(PrRole::Author, PrState::Draft, ReviewDecision::Approved, &["approved", "checks failing", "mine"])]
    #[case::own_open(PrRole::Author, PrState::Open, ReviewDecision::ChangesRequested, &["changes requested", "checks failing", "mine"])]
    #[case::own_merged(PrRole::Author, PrState::Merged, ReviewDecision::Approved, &["mine"])]
    #[case::reviewing(PrRole::Reviewer { requested: true }, PrState::Open, ReviewDecision::Approved, &["mine"])]
    fn context_signals_keep_their_stored_form(
        #[case] role: PrRole,
        #[case] state: PrState,
        #[case] review: ReviewDecision,
        #[case] kinds: &[&str],
    ) {
        let pr = Context::PullRequest(PullRequest {
            role,
            state,
            review,
            checks: Checks::Failing,
            ..draft_pr()
        });
        let ticket = Context::Ticket(analysis_ticket(StatusCategory::ToDo));
        let contexts = [
            ThreadContext::new(ticket, Turn::New),
            ThreadContext::new(pr.clone(), Turn::Mine),
            ThreadContext::new(pr, Turn::Mine),
            ThreadContext::new(slack(Vec::new()), Turn::Theirs),
            ThreadContext::new(slack(Vec::new()), Turn::Done),
        ];
        let mut expected = kinds
            .iter()
            .map(|kind| format!("pr:example/ledger#12 {kind}"))
            .collect::<Vec<_>>();
        expected.push("ticket:INV-7 new".to_owned());
        assert_eq!(wait_signals(&contexts, &[]), expected);
    }

    #[test]
    fn action_signals_keep_their_stored_form() {
        let repo = || "example/ledger".to_owned();
        let actions = [
            Action::TransitionTicket {
                key: key(),
                to_status: "In review".to_owned(),
            },
            Action::ShareForReview {
                repo: repo(),
                number: 12,
            },
            Action::ShareStack {
                repo: repo(),
                numbers: vec![12, 13],
            },
            Action::MarkReady {
                repo: repo(),
                numbers: vec![12, 13],
                share: true,
                reviewers: ReviewerChange::default(),
            },
            Action::ChangeReviewers {
                repo: repo(),
                number: 12,
                change: ReviewerChange::default(),
            },
        ];
        assert_eq!(
            wait_signals(&[], &actions),
            [
                "move INV-7 to In review",
                "ready example/ledger#12,13",
                "reviewers example/ledger#12",
                "share example/ledger#12",
                "share example/ledger#12,13",
            ]
        );
    }

    #[test]
    fn waiting_holds_over_own_work_without_a_deadline() {
        let contexts = draft_scenario();
        let before = unwaited(&contexts, 30);
        let thread = waited(&contexts, &contexts, None, 1_000_000);
        assert_eq!(thread.state, ThreadState::Waiting);
        assert_eq!(
            thread.waiting,
            Some(Waiting {
                at: at(30),
                remind_at: None
            })
        );
        assert_eq!(thread.asked, None);
        assert_eq!(
            thread.contexts, before.contexts,
            "tabs keep their own state"
        );
    }

    #[test]
    fn a_reply_before_the_reminder_ends_the_wait() {
        let contexts = analysis_scenario();
        let replied = with_slack(contexts.clone(), &said(false, 40, "Yes, with VAT"));
        let thread = waited(&contexts, &replied, Some(100), 50);
        assert_eq!(thread.state, ThreadState::Inbox);
        assert_eq!(thread.waiting, None);
    }

    #[test]
    fn without_a_reply_the_reminder_brings_the_item_back() {
        let contexts = draft_scenario();
        let early = waited(&contexts, &contexts, Some(100), 99);
        assert_eq!(early.state, ThreadState::Waiting);

        let due = waited(&contexts, &contexts, Some(100), 100);
        assert_eq!(due.state, ThreadState::Inbox);
        assert_eq!(
            due.waiting,
            Some(Waiting {
                at: at(30),
                remind_at: Some(at(100))
            })
        );
        assert_eq!(
            due.asked, None,
            "a due reminder does not suggest waiting again"
        );
    }

    #[rstest]
    #[case::draft_pr(draft_scenario())]
    #[case::analysis_ticket(analysis_scenario())]
    fn own_messages_and_unchanged_or_edited_fetches_keep_the_wait(#[case] contexts: Vec<Context>) {
        let mut later = with_slack(contexts.clone(), &said(true, 45, "Any news?"));
        for context in &mut later {
            match context {
                Context::Ticket(ticket) => ticket.updated_at = at(60),
                Context::PullRequest(pr) => {
                    pr.updated_at = at(60);
                    pr.checks = Checks::Pending;
                }
                Context::Slack(_) | Context::Note(_) => {}
            }
        }
        for after in [&contexts, &later] {
            let thread = waited(&contexts, after, Some(100), 70);
            assert_eq!(thread.state, ThreadState::Waiting);
        }
    }

    #[rstest]
    #[case::failing_checks(|pr: &mut PullRequest| pr.checks = Checks::Failing)]
    #[case::approval(|pr: &mut PullRequest| pr.review = ReviewDecision::Approved)]
    #[case::requested_changes(|pr: &mut PullRequest| pr.review = ReviewDecision::ChangesRequested)]
    #[case::review(|pr: &mut PullRequest| pr.reviewed_at = Some(at(40)))]
    #[case::review_comment(|pr: &mut PullRequest| {
        pr.unanswered.push(said(false, 40, "Why round here?"));
    })]
    fn newly_actionable_pull_request_changes_end_the_wait(#[case] change: fn(&mut PullRequest)) {
        let contexts = draft_scenario();
        let changed = with_pr(contexts.clone(), change);
        let thread = waited(&contexts, &changed, Some(100), 50);
        assert_eq!(thread.state, ThreadState::Inbox);
        assert_eq!(thread.waiting, None);
    }

    #[test]
    fn checks_that_already_failed_do_not_end_the_wait() {
        let failing = with_pr(draft_scenario(), |pr| pr.checks = Checks::Failing);
        let thread = waited(&failing, &failing, None, 50);
        assert_eq!(thread.state, ThreadState::Waiting);
    }

    #[test]
    fn a_new_ask_ends_the_wait() {
        let contexts = analysis_scenario();
        let mut asked = contexts.clone();
        let mut review = draft_pr();
        review.number = 13;
        review.state = PrState::Open;
        review.role = PrRole::Reviewer { requested: true };
        asked.push(Context::PullRequest(review));
        let thread = waited(&contexts, &asked, None, 50);
        assert_eq!(thread.waiting, None);
        assert_eq!(thread.state, ThreadState::Inbox);
    }

    #[test]
    fn a_finished_item_settles_instead_of_waiting() {
        let contexts = analysis_scenario();
        let mut done = contexts.clone();
        done[0] = Context::Ticket(analysis_ticket(StatusCategory::Done));
        let thread = waited(&contexts, &done, Some(100), 50);
        assert_eq!(thread.state, ThreadState::Settled { at: at(20) });
        assert_eq!(thread.waiting, None);
    }

    #[test]
    fn a_snooze_mark_outranks_a_stored_wait() {
        let contexts = draft_scenario();
        let waits = waits_for(&contexts, None);
        let id = assert_some!(waits.keys().next()).clone();
        let marks = HashMap::from([(id, Mark::Snoozed { until: at(100) })]);
        let thread = build(&contexts, &marks, &waits, 50);
        assert_eq!(thread.state, ThreadState::Snoozed { until: at(100) });
        assert_eq!(thread.waiting, None);
    }

    #[rstest]
    #[case::statement(with_slack(analysis_scenario(), &said(true, 25, "Thanks, I'll look")))]
    #[case::answered(with_slack(analysis_scenario(), &said(false, 25, "Sure, give me an hour")))]
    #[case::failing_checks(with_pr(draft_scenario(), |pr| pr.checks = Checks::Failing))]
    #[case::review_comment(with_pr(draft_scenario(), |pr| {
        pr.unanswered.push(said(false, 25, "Why round here?"));
    }))]
    fn ambiguous_exchanges_suggest_nothing(#[case] contexts: Vec<Context>) {
        let thread = unwaited(&contexts, 30);
        assert_eq!(thread.state, ThreadState::Inbox);
        assert_eq!(thread.asked, None);
    }

    #[test]
    fn a_pull_request_awaiting_review_still_waits_on_its_own() {
        let open = with_pr(draft_scenario(), |pr| pr.state = PrState::Open);
        let threads = build_threads(
            &Input {
                contexts: &open,
                marks: &HashMap::new(),
                waits: &HashMap::new(),
                context_marks: &HashMap::new(),
                shared_for_review: &HashSet::from([ThreadId::for_pull_request(
                    "example/ledger",
                    12,
                )]),
                jira_projects: &["INV"],
                workflow: &WorkflowConfig::default(),
                auto_transitions: &HashMap::new(),
                auto_settle_on_merge: true,
                placements: &HashMap::new(),
                reads: &ReadState::default(),
            },
            at(30),
        );
        let thread = assert_some!(threads.first());
        assert_eq!(thread.state, ThreadState::Waiting);
        assert_eq!(thread.waiting, None);
        assert_eq!(thread.asked, None);
    }
}
