use crate::{
    domain::{
        Awaited, AwaitedKind, Checks, Context, PrRole, PrState, PullRequest, ReviewDecision,
        SlackThread, StatusCategory, Thread, ThreadState, TicketKey, TicketLink,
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
    /// A result of the work, such as a merge, a review, or a finished
    /// ticket, rather than talk about it
    pub outcome: bool,
}

impl Finished {
    const fn outcome(evidence: String, detail: String) -> Self {
        Self {
            evidence,
            covers: Vec::new(),
            detail,
            outcome: true,
        }
    }

    const fn talk(evidence: String, detail: String) -> Self {
        Self {
            evidence,
            covers: Vec::new(),
            detail,
            outcome: false,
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
                        let mut merge = Finished::outcome(
                            pr_evidence(pr, "merged"),
                            format!("My pull request was merged: {}", pr.title),
                        );
                        merge.covers = pr.ticket.iter().map(ticket_evidence).collect();
                        merge
                    });
                }
                Context::PullRequest(pr) => {
                    if let Some(kind) = closed_or_reviewed_kind(pr) {
                        sort(Some(kind.at(pr)), &mut || kind.finish(pr));
                    }
                }
                Context::Ticket(ticket) if ticket.category == StatusCategory::Done => {
                    let at = (!self.merged.contains(&ticket.key)).then_some(ticket.updated_at);
                    sort(at, &mut || {
                        let detail = format!(
                            "Assigned ticket status is {}: {}",
                            ticket.status, ticket.summary,
                        );
                        Finished::outcome(ticket_evidence(&ticket.key), detail)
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
            let mut settled = Finished::talk(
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
    /// GitHub does not say here when a pull request closed, so its last
    /// change dates that. Snapshots saved before review times were kept fall
    /// back to it too.
    fn at(self, pr: &PullRequest) -> Timestamp {
        match self {
            Self::Closed => pr.updated_at,
            Self::Reviewed => pr.my_reviewed_at.unwrap_or(pr.updated_at),
        }
    }

    fn finish(self, pr: &PullRequest) -> Finished {
        match self {
            Self::Closed => Finished::outcome(
                pr_evidence(pr, "closed"),
                format!("My pull request was closed: {}", pr.title),
            ),
            Self::Reviewed => Finished::outcome(
                pr_evidence(pr, "reviewed"),
                format!("I reviewed someone else's pull request: {}", pr.title),
            ),
        }
    }
}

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
    Some(Finished::talk(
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
                    "{}: {}",
                    open_work(pr),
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

/// What is left to do on the user's open pull request. An approval alone does
/// not finish it: a draft, failing checks, and unanswered comments still need
/// work before it can merge.
fn open_work(pr: &PullRequest) -> &'static str {
    if pr.checks == Checks::Failing {
        "My open pull request has failing checks to fix"
    } else if !pr.unanswered.is_empty() {
        "My open pull request has review comments to answer"
    } else if pr.state == PrState::Open && pr.review == ReviewDecision::Approved {
        "My pull request is approved but not merged yet"
    } else {
        "My open pull request"
    }
}

/// What the user waits for in `awaited`, or `None` when it does not block them.
///
/// Someone else having the next step, such as testing a finished ticket or
/// answering the user's review, is not a blocker: the user asked for nothing
/// there and can carry on.
pub fn blocker_detail(awaited: &Awaited<'_>, now: Timestamp) -> Option<String> {
    (awaited.kind != AwaitedKind::Move).then(|| awaited_detail(awaited, now))
}

fn awaited_detail(awaited: &Awaited<'_>, now: Timestamp) -> String {
    let Some(context) = awaited.context else {
        return "Waiting on someone else's next move".to_owned();
    };
    match (context, awaited.kind) {
        (Context::PullRequest(pr), AwaitedKind::Review) => {
            format!("My pull request is pending review: {}", pr.title)
        }
        (Context::PullRequest(pr), _) => format!("Waiting on a pull request: {}", pr.title),
        (Context::Ticket(ticket), _) => {
            format!("Waiting for a reply on a ticket: {}", ticket.summary)
        }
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
mod tests {
    use super::*;
    use crate::{
        domain::{ChannelKind, ThreadId},
        fixtures::builders,
    };
    use claims::{assert_ok, assert_some};
    use rstest::{fixture, rstest};

    const START: &str = "2026-12-07T08:00:00Z";
    const BEFORE: &str = "2026-12-03T12:00:00Z";
    const DURING: &str = "2026-12-08T12:00:00Z";
    const CUTOFF: &str = "2026-12-10T08:00:00Z";
    const AFTER: &str = "2026-12-10T08:05:00Z";
    const MERGED: &str = "My pull request was merged: Export";
    const TICKET_DONE: &str = "Assigned ticket status is Done: Export";

    fn timestamp(text: &str) -> Timestamp {
        assert_ok!(text.parse())
    }

    fn settled(at: &str) -> ThreadState {
        ThreadState::Settled { at: timestamp(at) }
    }

    fn window() -> MeetingWindow {
        MeetingWindow {
            recent_start: timestamp(START),
            recent_end: timestamp(CUTOFF),
            now: timestamp(CUTOFF),
        }
    }

    fn item(contexts: Vec<Context>, state: ThreadState) -> Thread {
        builders::thread(
            ThreadId::for_ticket(&key("APP-8")),
            "APP-8 Export",
            None,
            contexts.into_iter().map(builders::theirs).collect(),
            state,
        )
    }

    fn found(contexts: Vec<Context>, state: ThreadState, reported: &Reported) -> Vec<Finished> {
        let thread = item(contexts, state);
        Scope::new(&[&thread], &window(), reported).finished(&thread)
    }

    fn details(contexts: Vec<Context>, state: ThreadState) -> Vec<String> {
        found(contexts, state, &Reported::default())
            .into_iter()
            .map(|finished| finished.detail)
            .collect()
    }

    fn key(text: &str) -> TicketKey {
        assert_some!(TicketKey::parse(text))
    }

    #[fixture]
    fn conversation() -> Context {
        let colleague = builders::person("author", "Author");
        let me = builders::me();
        let messages = vec![
            builders::message(&colleague, "I will check.", timestamp(START)),
            builders::message(
                &colleague,
                "The service is reachable again.",
                timestamp("2026-12-07T10:00:00Z"),
            ),
            builders::message(
                &me,
                "I retried the import successfully.",
                timestamp("2026-12-07T11:00:00Z"),
            ),
        ];
        Context::Slack(builders::slack(
            "support",
            ChannelKind::Channel,
            messages,
            None,
        ))
    }

    fn ticket(name: &str, category: StatusCategory, updated_at: &str) -> Context {
        let status = if category == StatusCategory::Done {
            "Done"
        } else {
            "In progress"
        };
        builders::ticket(
            &key(name),
            "Export",
            (status, category),
            timestamp(updated_at),
        )
    }

    /// A pull request for APP-8 that last changed after the cutoff, as a
    /// merged one does when its branch is deleted
    fn merged(number: u64, at: &str) -> Context {
        let mut pr = builders::pull_request(
            ("app", number),
            "Export",
            builders::me(),
            timestamp("2026-12-11T09:00:00Z"),
        );
        pr.state = PrState::Merged;
        pr.merged_at = Some(timestamp(at));
        pr.ticket = Some(key("APP-8"));
        Context::PullRequest(pr)
    }

    /// A pull request reviewed at `at` that changed again after the cutoff, as
    /// one does when its author merges it
    fn reviewed_then_merged(at: &str) -> Context {
        let mut context = reviewed(AFTER);
        if let Context::PullRequest(pr) = &mut context {
            pr.state = PrState::Merged;
            pr.merged_at = Some(timestamp(AFTER));
            pr.my_reviewed_at = Some(timestamp(at));
        }
        context
    }

    fn reviewed(updated_at: &str) -> Context {
        let mut pr = builders::pull_request(
            ("app", 7),
            "Import",
            builders::person("author", "Author"),
            timestamp(updated_at),
        );
        pr.role = PrRole::Reviewer { requested: false };
        Context::PullRequest(pr)
    }

    #[rstest]
    #[case::colleague(
        "2026-12-07T10:30:00Z",
        "Someone else wrote in Slack: The service is reachable again."
    )]
    #[case::own_reply(
        "2026-12-07T11:00:00Z",
        "I wrote in Slack: I retried the import successfully."
    )]
    #[case::nothing_since_the_reporting_start("2026-12-07T09:00:00Z", "Thread marked settled")]
    fn reports_who_supplied_the_latest_relevant_update(
        conversation: Context,
        #[case] settled_at: &str,
        #[case] expected: &str,
    ) {
        assert_eq!(details(vec![conversation], settled(settled_at)), [expected]);
    }

    #[rstest]
    #[case::merged_in_the_window(vec![merged(42, DURING)], settled(DURING), &[MERGED])]
    #[case::merged_before_the_window(vec![merged(42, BEFORE)], settled(DURING), &[])]
    #[case::merged_after_the_cutoff(vec![merged(42, AFTER)], settled(AFTER), &[])]
    #[case::merged_and_still_open(vec![merged(42, DURING)], ThreadState::Inbox, &[MERGED])]
    #[case::merged_and_dismissed_again_after_the_cutoff(
        vec![merged(42, DURING)], settled(AFTER), &[MERGED],
    )]
    #[case::ticket_closed_long_after_the_merge(
        vec![merged(42, BEFORE), ticket("APP-8", StatusCategory::Done, DURING)],
        settled(DURING),
        &[],
    )]
    #[case::the_merge_reports_its_ticket(
        vec![merged(42, DURING), ticket("APP-8", StatusCategory::Done, DURING)],
        settled(DURING),
        &[MERGED],
    )]
    #[case::another_ticket_beside_an_old_merge(
        vec![merged(42, BEFORE), ticket("APP-9", StatusCategory::Done, DURING)],
        settled(DURING),
        &[TICKET_DONE],
    )]
    #[case::ticket_done_in_the_window(
        vec![ticket("APP-8", StatusCategory::Done, DURING)], settled(DURING), &[TICKET_DONE],
    )]
    #[case::ticket_done_and_dismissed_again_after_the_cutoff(
        vec![ticket("APP-8", StatusCategory::Done, DURING)], settled(AFTER), &[TICKET_DONE],
    )]
    #[case::ticket_done_after_the_cutoff(
        vec![ticket("APP-8", StatusCategory::Done, AFTER)], settled(AFTER), &[],
    )]
    #[case::ticket_done_before_the_window(
        vec![ticket("APP-8", StatusCategory::Done, BEFORE)], settled(DURING), &[],
    )]
    #[case::ticket_done_in_an_open_item(
        vec![ticket("APP-8", StatusCategory::Done, DURING)], ThreadState::Waiting, &[TICKET_DONE],
    )]
    #[case::ticket_done_after_its_item_settled(
        vec![ticket("APP-8", StatusCategory::Done, DURING)], settled(BEFORE), &[TICKET_DONE],
    )]
    #[case::ticket_done_after_the_merge_of_another_settled_the_item(
        vec![merged(42, BEFORE), ticket("APP-9", StatusCategory::Done, DURING)],
        settled(BEFORE),
        &[TICKET_DONE],
    )]
    #[case::reviewed_in_the_window(
        vec![reviewed(DURING)],
        settled(DURING),
        &["I reviewed someone else's pull request: Import"],
    )]
    #[case::reviewed_before_the_window(vec![reviewed(BEFORE)], settled(DURING), &[])]
    #[case::reviewed_in_the_window_and_merged_later(
        vec![reviewed_then_merged(DURING)],
        settled(AFTER),
        &["I reviewed someone else's pull request: Import"],
    )]
    #[case::reviewed_before_the_window_and_merged_later(
        vec![reviewed_then_merged(BEFORE)], settled(AFTER), &[],
    )]
    #[case::open_ticket_settled_by_hand(
        vec![ticket("APP-8", StatusCategory::InProgress, BEFORE)],
        settled(DURING),
        &["Thread marked settled"],
    )]
    #[case::open_ticket_settled_after_the_cutoff(
        vec![ticket("APP-8", StatusCategory::InProgress, BEFORE)], settled(AFTER), &[],
    )]
    fn dates_finished_work_by_its_own_time_not_when_the_item_settled(
        #[case] contexts: Vec<Context>,
        #[case] state: ThreadState,
        #[case] expected: &[&str],
    ) {
        assert_eq!(details(contexts, state), expected);
    }

    #[rstest]
    fn a_conversation_dismissed_after_the_cutoff_waits_for_the_next_standup(conversation: Context) {
        assert_eq!(
            details(vec![conversation], settled(AFTER)),
            Vec::<String>::new()
        );
    }

    #[rstest]
    fn a_reported_conversation_dismissed_again_is_not_new_work(conversation: Context) {
        let first = found(
            vec![conversation.clone()],
            settled(DURING),
            &Reported::default(),
        );
        let reported = first
            .into_iter()
            .flat_map(|finished| {
                let mut evidence = finished.covers;
                evidence.push(finished.evidence);
                evidence
            })
            .collect::<Reported>();
        assert_eq!(found(vec![conversation], settled(CUTOFF), &reported), []);
    }

    #[rstest]
    fn a_reported_conversation_covers_its_ticket_closing_later(conversation: Context) {
        let open = ticket("APP-8", StatusCategory::InProgress, BEFORE);
        let first = found(
            vec![open, conversation.clone()],
            settled(DURING),
            &Reported::default(),
        );
        let reported = first
            .into_iter()
            .flat_map(|finished| finished.covers)
            .collect::<Reported>();
        let closed = ticket("APP-8", StatusCategory::Done, DURING);
        assert_eq!(
            found(vec![closed, conversation], settled(BEFORE), &reported),
            []
        );
    }

    #[rstest]
    fn a_merge_reports_its_ticket_from_another_work_item() {
        let merge = item(vec![merged(42, DURING)], settled(DURING));
        let mut closed = item(
            vec![ticket("APP-8", StatusCategory::Done, DURING)],
            settled(DURING),
        );
        closed.id = ThreadId::for_ticket(&key("APP-9"));
        let (window, reported) = (window(), Reported::default());
        let scope = Scope::new(&[&merge, &closed], &window, &reported);
        assert_eq!(scope.finished(&merge).len(), 1);
        assert_eq!(scope.finished(&closed), []);
    }

    #[rstest]
    fn an_item_reported_as_settled_covers_its_ticket_closing_later() {
        let open = vec![ticket("APP-8", StatusCategory::InProgress, BEFORE)];
        let first = found(open, settled(DURING), &Reported::default());
        let reported = first
            .into_iter()
            .flat_map(|finished| finished.covers)
            .collect::<Reported>();
        let closed = vec![ticket("APP-8", StatusCategory::Done, DURING)];
        assert_eq!(found(closed, settled(DURING), &reported), []);
    }

    #[rstest]
    fn talk_about_work_finished_earlier_is_not_new_work(conversation: Context) {
        let contexts = vec![merged(42, BEFORE), conversation];
        assert_eq!(details(contexts, settled(CUTOFF)), Vec::<String>::new());
    }

    #[rstest]
    fn talk_supports_work_finished_in_the_window(conversation: Context) {
        let contexts = vec![merged(42, DURING), conversation];
        assert_eq!(
            details(contexts, settled(CUTOFF)),
            [
                MERGED,
                "I wrote in Slack: I retried the import successfully."
            ],
        );
    }

    #[rstest]
    fn reported_work_stays_reported_whatever_changes_around_it(conversation: Context) {
        let first = found(
            vec![merged(42, DURING)],
            settled(DURING),
            &Reported::default(),
        );
        let reported = first
            .into_iter()
            .flat_map(|finished| {
                let mut evidence = finished.covers;
                evidence.push(finished.evidence);
                evidence
            })
            .collect::<Reported>();

        let mut renamed = merged(42, DURING);
        if let Context::PullRequest(pr) = &mut renamed {
            "Export all invoices".clone_into(&mut pr.title);
        }
        // Dismissed again after someone wrote, and its ticket closed at last
        let again = vec![
            renamed,
            ticket("APP-8", StatusCategory::Done, DURING),
            conversation,
        ];
        assert_eq!(found(again, settled(CUTOFF), &reported), []);

        // GitHub no longer lists the merged pull request
        let closed_late = vec![ticket("APP-8", StatusCategory::Done, DURING)];
        assert_eq!(found(closed_late, settled(CUTOFF), &reported), []);

        let same_title = vec![merged(42, DURING), merged(43, DURING)];
        let next = found(same_title, settled(CUTOFF), &reported);
        assert_eq!(
            next.iter()
                .map(|finished| finished.evidence.as_str())
                .collect::<Vec<_>>(),
            ["pr:brightmoor/app#43 merged"],
        );
    }
}
