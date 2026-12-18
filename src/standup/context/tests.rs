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
        previous: timestamp(START),
        next: timestamp(CUTOFF),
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
