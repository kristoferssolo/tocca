use crate::{
    domain::{
        Awaited, AwaitedKind, Context, PrRole, PrState, PullRequest, SlackThread, StatusCategory,
        Thread, ThreadState, TicketKey, TicketLink,
    },
    standup::{reported::Reported, window::MeetingWindow},
};
use jiff::Timestamp;

/// Something a work item shows was finished
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    /// Identifies it across standups, whatever its title becomes
    pub evidence: String,
    /// The ticket this merge finished, which closing later would not make
    /// new work
    pub covers: Option<String>,
    pub detail: String,
}

impl Finished {
    const fn new(evidence: String, detail: String) -> Self {
        Self {
            evidence,
            covers: None,
            detail,
        }
    }
}

/// What `thread` shows was finished in the reporting `window`, without what
/// `reported` holds.
///
/// A merge is dated by its own time, whatever the state of the work item. A
/// ticket, a closed or reviewed pull request, and Slack say when they last
/// changed, not when the work was done, so they count only in an item settled
/// since the window started, and only up to that time. An item settles again
/// whenever the user dismisses it, so one whose tickets and pull requests all
/// finished before the window, or were reported, shows nothing, whatever was
/// said in Slack since.
pub fn finished(thread: &Thread, window: &MeetingWindow, reported: &Reported) -> Vec<Finished> {
    let (start, end) = (window.recent_start, window.recent_end);
    let mut work = Work {
        start,
        reported,
        found: Vec::new(),
        is_older: false,
    };
    let pull_requests = || {
        thread
            .contexts
            .iter()
            .filter_map(|context| match &context.context {
                Context::PullRequest(pr) => Some(pr),
                _ => None,
            })
    };
    let merged = || pull_requests().filter(|pr| is_my_merge(pr));
    for pr in merged() {
        let mut merge = Finished::new(
            pr_evidence(pr, "merged"),
            format!("My pull request was merged: {}", pr.title),
        );
        merge.covers = pr.ticket.as_ref().map(ticket_evidence);
        work.add(pr.merged_at.unwrap_or(pr.updated_at), end, merge);
    }
    let settled_at = match thread.state {
        ThreadState::Settled { at } if at > start => at,
        _ => return work.found,
    };
    let until = settled_at.min(end);
    for context in &thread.contexts {
        match &context.context {
            // The merge reports the work, and its ticket often closes much later
            Context::Ticket(ticket)
                if ticket.category == StatusCategory::Done
                    && !merged().any(|pr| pr.ticket.as_ref() == Some(&ticket.key)) =>
            {
                let detail = format!(
                    "Assigned ticket status is {}: {}",
                    ticket.status, ticket.summary,
                );
                let done = Finished::new(ticket_evidence(&ticket.key), detail);
                work.add(ticket.updated_at, until, done);
            }
            Context::PullRequest(pr) => {
                if let Some(done) = closed_or_reviewed(pr) {
                    work.add(pr.updated_at, until, done);
                }
            }
            _ => {}
        }
    }
    if work.found.is_empty() && work.is_older {
        return work.found;
    }
    for context in &thread.contexts {
        if let Context::Slack(slack) = &context.context
            && let Some(said) = said_in_slack(slack, start, until)
            && work.is_new(&said)
        {
            work.found.push(said);
        }
    }
    let settled = Finished::new(
        format!("settled:{}", thread.id.as_str()),
        "Thread marked settled".to_owned(),
    );
    if work.found.is_empty() && settled_at <= end && work.is_new(&settled) {
        work.found.push(settled);
    }
    work.found
}

/// The tickets and pull requests of one work item, sorted into what the
/// window reports and what an earlier standup covered
struct Work<'a> {
    start: Timestamp,
    reported: &'a Reported,
    found: Vec<Finished>,
    is_older: bool,
}

impl Work<'_> {
    fn is_new(&self, finished: &Finished) -> bool {
        !self.reported.contains(&finished.evidence)
    }

    /// Sorts something finished at `at`. After `until` it belongs to a later
    /// standup.
    fn add(&mut self, at: Timestamp, until: Timestamp, finished: Finished) {
        if at > until {
            return;
        }
        if at > self.start && self.is_new(&finished) {
            self.found.push(finished);
        } else {
            self.is_older = true;
        }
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

/// GitHub does not say here when the user reviewed, or when a pull request
/// closed, so its last change dates both
fn closed_or_reviewed(pr: &PullRequest) -> Option<Finished> {
    match (pr.role, pr.state) {
        (PrRole::Author, PrState::Closed) => Some(Finished::new(
            pr_evidence(pr, "closed"),
            format!("My pull request was closed: {}", pr.title),
        )),
        (PrRole::Reviewer { requested: false }, _) => Some(Finished::new(
            pr_evidence(pr, "reviewed"),
            format!("I reviewed someone else's pull request: {}", pr.title),
        )),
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

    fn found(contexts: Vec<Context>, state: ThreadState, reported: &Reported) -> Vec<Finished> {
        let thread = builders::thread(
            ThreadId::for_ticket(&key("APP-8")),
            "APP-8 Export",
            None,
            contexts.into_iter().map(builders::theirs).collect(),
            state,
        );
        let window = MeetingWindow {
            previous: timestamp(START),
            next: timestamp(CUTOFF),
            recent_start: timestamp(START),
            recent_end: timestamp(CUTOFF),
            now: timestamp(CUTOFF),
        };
        finished(&thread, &window, reported)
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
    #[case::own_reply_when_dismissed_after_the_cutoff(
        AFTER,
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
        vec![ticket("APP-8", StatusCategory::Done, DURING)], ThreadState::Waiting, &[],
    )]
    #[case::reviewed_in_the_window(
        vec![reviewed(DURING)],
        settled(DURING),
        &["I reviewed someone else's pull request: Import"],
    )]
    #[case::reviewed_before_the_window(vec![reviewed(BEFORE)], settled(DURING), &[])]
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
            .flat_map(|finished| [Some(finished.evidence), finished.covers])
            .flatten()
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
