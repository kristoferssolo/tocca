use crate::{
    domain::{
        ChannelKind, Checks, Context, ContextMark, ContextStatus, Mark, Message, Placed, Placement,
        PrRole, PrState, PullRequest, ReadMark, ReviewDecision, SlackThread, StatusCategory,
        ThreadContext, ThreadId, Turn,
    },
    engine::workflow::TicketStep,
};
use jiff::Timestamp;

pub(super) fn context_turn(
    context: &Context,
    id: &ThreadId,
    has_open_pr: bool,
    step: &TicketStep,
) -> Turn {
    match context {
        Context::Ticket(ticket) => match (ticket.category, step) {
            (StatusCategory::Done, _) => Turn::Done,
            _ if ticket.not_mine => Turn::Theirs,
            (_, TicketStep::Manual(_)) => Turn::Mine,
            (StatusCategory::InProgress, TicketStep::None) if !has_open_pr => Turn::Mine,
            (StatusCategory::ToDo, TicketStep::None) if !has_open_pr => Turn::New,
            _ => Turn::Theirs,
        },
        Context::PullRequest(pr) => pr_turn(pr),
        Context::Slack(slack) => slack_turn(slack),
        Context::Note(note) if id.as_str().strip_prefix("note:") == Some(note.id.0.as_str()) => {
            Turn::Mine
        }
        Context::Note(_) => Turn::Done,
    }
}

fn pr_turn(pr: &PullRequest) -> Turn {
    if matches!(pr.state, PrState::Merged | PrState::Closed) {
        return Turn::Done;
    }
    match pr.role {
        PrRole::Author
            if pr.state == PrState::Draft
                || !pr.unanswered.is_empty()
                || pr.checks == Checks::Failing
                || matches!(
                    pr.review,
                    ReviewDecision::Approved | ReviewDecision::ChangesRequested
                ) =>
        {
            Turn::Mine
        }
        PrRole::Reviewer { requested: true } => Turn::New,
        _ => Turn::Theirs,
    }
}

/// The derived turn of a Slack conversation. Having the last word is not
/// waiting on anyone; a reply makes it the user's move, unless it asks the
/// user directly.
#[must_use]
pub fn slack_turn(slack: &SlackThread) -> Turn {
    match slack.messages.last() {
        Some(message) if message.from_me => Turn::Done,
        None => Turn::Done,
        Some(_) if slack.kind == ChannelKind::DirectMessage => Turn::New,
        Some(_) => {
            let mut mentioned = false;
            for message in slack.messages.iter().rev() {
                if message.from_me {
                    return if mentioned { Turn::New } else { Turn::Mine };
                }
                mentioned |= message.mentions_me;
            }
            Turn::New
        }
    }
}

/// Messages after the user's last one
fn unanswered(messages: &[Message]) -> &[Message] {
    let start = messages
        .iter()
        .rposition(|message| message.from_me)
        .map_or(0, |mine| mine.saturating_add(1));
    messages.get(start..).unwrap_or_default()
}

/// The latest message someone else wrote that mentions the user and that the
/// user has not answered since
fn unanswered_mention(messages: &[Message]) -> Option<Timestamp> {
    unanswered(messages)
        .iter()
        .filter(|message| message.mentions_me && !message.from_me)
        .map(|message| message.at)
        .max()
}

/// Whether `context`, whose derived turn is `auto`, asks the user while no
/// status is set on it
#[must_use]
pub fn asks(context: &Context, auto: Turn) -> bool {
    ask_at(context, auto, None).is_some()
}

/// When `context`, whose derived turn is `auto`, started asking the user.
/// `placement` is where the user put it by hand, if they did.
fn ask_at(context: &Context, auto: Turn, placement: Option<&Placement>) -> Option<Timestamp> {
    let new = auto == Turn::New;
    match context {
        Context::Ticket(ticket) if ticket.not_mine => {
            let added_at = placement.and_then(|placement| placement.added_at);
            unanswered_mention(&ticket.discussion.comments)
                .filter(|&at| added_at.is_none_or(|added_at| at > added_at))
        }
        Context::Ticket(ticket) => new
            .then_some(ticket.updated_at)
            .max(unanswered_mention(&ticket.discussion.comments)),
        Context::PullRequest(pr) => new
            .then_some(pr.updated_at)
            .max(unanswered_mention(&pr.unanswered)),
        Context::Slack(slack) => new
            .then(|| slack.messages.last().map(|message| message.at))
            .flatten(),
        Context::Note(_) => None,
    }
}

/// The latest message someone else wrote in `context`
#[must_use]
pub fn incoming_at(context: &Context) -> Option<Timestamp> {
    MessageActivity::of(context).incoming
}

/// The latest activity by someone else in `context` that unread state
/// counts: a message or review from someone else, or the arrival of its ask
#[must_use]
pub fn latest_activity(context: &ThreadContext) -> Option<Timestamp> {
    MessageActivity::of(&context.context)
        .others
        .max(context.ask)
}

#[derive(Clone, Copy, Default)]
pub(super) struct MessageActivity {
    pub(super) incoming: Option<Timestamp>,
    pub(super) outgoing: Option<Timestamp>,
    /// Includes reviews without comments, which do not change the turn
    pub(super) others: Option<Timestamp>,
}

impl MessageActivity {
    pub(super) fn of(context: &Context) -> Self {
        let (messages, track_outgoing, reviewed_at) = match context {
            Context::Ticket(ticket) => (ticket.discussion.comments.as_slice(), true, None),
            // `unanswered` holds only review threads that wait on the user, and
            // a reply takes its thread out, so it never has the user's messages
            Context::PullRequest(pr) => (pr.unanswered.as_slice(), false, pr.reviewed_at),
            Context::Slack(slack) => (slack.messages.as_slice(), true, None),
            Context::Note(_) => return Self::default(),
        };
        let mut incoming: Option<Timestamp> = None;
        let mut outgoing: Option<Timestamp> = None;
        for message in messages {
            if !message.from_me {
                incoming = incoming.max(Some(message.at));
            } else if track_outgoing {
                outgoing = outgoing.max(Some(message.at));
            }
        }
        Self {
            incoming,
            outgoing,
            others: incoming.max(reviewed_at),
        }
    }
}

/// When the user last read `context`, if it is unread. `ask` is the context's
/// [`ThreadContext::ask`], and activity before `since` counts as read.
pub(super) fn unread_since(
    context: &Context,
    ask: Option<Timestamp>,
    since: Timestamp,
    read: Option<&ReadMark>,
    activity: MessageActivity,
) -> Option<Timestamp> {
    if matches!(context, Context::Note(_)) {
        return None;
    }
    let read_at = read
        .map_or(since, |read| read.read_at.max(since))
        .max(activity.outgoing.unwrap_or(since));
    if read.is_some_and(|read| read.unread) {
        return Some(read_at);
    }
    // A new ticket or review request has no arrival time, so its ask moves
    // with every edit. It counts only until the user first reads the
    // context, so an edit does not make a read ask unread again.
    let ask = ask.filter(|_| read.is_none());
    activity
        .others
        .max(ask)
        .filter(|&at| at > read_at)
        .map(|_| read_at)
}

/// Whether `slack` has a direct mention from someone else after `at`
fn has_mention_after(slack: &SlackThread, at: Timestamp) -> bool {
    slack.skipped_mention_at.is_some_and(|mention| mention > at)
        || slack
            .messages
            .iter()
            .any(|message| message.mentions_me && !message.from_me && message.at > at)
}

/// Only explicit dismissals silence a channel. Slack retains the root even
/// when it trims replies, so a new conversation on the same ticket stays active.
pub(super) fn quiet_channel_since(
    context: &Context,
    stored: Option<Mark>,
    mark: Option<&ContextMark>,
) -> Option<Timestamp> {
    let Context::Slack(slack) = context else {
        return None;
    };
    if slack.kind != ChannelKind::Channel {
        return None;
    }
    if let Some(Mark::Settled { at }) = stored
        && slack.messages.first().is_some_and(|root| root.at <= at)
        && !has_mention_after(slack, at)
    {
        return Some(at);
    }
    mark.filter(|mark| mark.status == ContextStatus::Done)
        .map(|mark| mark.at)
}

/// Whether `mark` still holds over a context whose derived turn is `auto`.
///
/// [`ContextStatus::Done`] on a [`ChannelKind::Channel`] Slack conversation
/// holds until someone else mentions the user directly after `mark.at`, even
/// when `auto` changes.
#[must_use]
pub fn mark_holds(context: &Context, auto: Turn, mark: &ContextMark) -> bool {
    holds_at(context, auto, mark, incoming_at(context))
}

pub(super) fn holds_at(
    context: &Context,
    auto: Turn,
    mark: &ContextMark,
    incoming: Option<Timestamp>,
) -> bool {
    match context {
        Context::Note(_) => false,
        Context::Slack(slack)
            if mark.status == ContextStatus::Done && slack.kind == ChannelKind::Channel =>
        {
            !has_mention_after(slack, mark.at)
        }
        _ => mark.auto == auto && incoming.is_none_or(|at| at <= mark.at),
    }
}

pub(super) fn with_mark(
    context: &Context,
    auto: Turn,
    mark: Option<&ContextMark>,
    placement: Option<&Placement>,
) -> ThreadContext {
    let manual = mark.map(|mark| mark.status);
    ThreadContext {
        context: context.clone(),
        turn: manual.map_or(auto, ContextStatus::turn),
        manual,
        ask: if manual.is_some() {
            None
        } else {
            ask_at(context, auto, placement)
        },
        placed: placement.map(|placement| {
            if placement.added_at.is_some() {
                Placed::Added
            } else {
                Placed::Moved
            }
        }),
        unread: None,
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        domain::{
            Action, ChannelKind,
            Checks::{self, Failing, Passing},
            Context, ContextStatus, Message, Note, NoteId,
            PrRole::{self, Author, Reviewer},
            PrState::{self, Closed, Draft, Merged, Open},
            ReadMark, ReadState,
            ReviewDecision::{self, Approved, ChangesRequested, Pending},
            Staging, StatusCategory, ThreadId, ThreadState, TicketKey, Turn,
        },
        engine::{
            Input, WorkflowConfig, build_threads,
            tests::{
                channel, dm, mark, marked_thread, merged_pr, message, pr, said, single_thread,
                slack, ticket, time, tower_key,
            },
        },
    };
    use claims::assert_some;
    use jiff::Timestamp;
    use rstest::rstest;
    use std::{
        collections::{HashMap, HashSet},
        slice,
    };

    /// When `context` was last read while it is unread, with activity before
    /// second 5 counted as read and `read` stored for it
    fn unread_in(context: &Context, read: Option<(i64, bool)>) -> Option<Timestamp> {
        let reads = ReadState {
            since: time(5),
            contexts: read
                .map(|(second, unread)| {
                    (
                        context.key(),
                        ReadMark {
                            read_at: time(second),
                            unread,
                        },
                    )
                })
                .into_iter()
                .collect(),
        };
        let threads = build_threads(
            &Input {
                contexts: slice::from_ref(context),
                marks: &HashMap::new(),
                waits: &HashMap::new(),
                context_marks: &HashMap::new(),
                shared_for_review: &HashSet::new(),
                jira_projects: &["TWR"],
                workflow: &WorkflowConfig::default(),
                auto_transitions: &HashMap::new(),
                auto_settle_on_merge: true,
                placements: &HashMap::new(),
                reads: &reads,
            },
            time(30),
        );
        let thread = assert_some!(threads.into_iter().next());
        assert_some!(thread.contexts.into_iter().next()).unread
    }

    fn commented(comments: Vec<Message>) -> Context {
        let key = assert_some!(TicketKey::parse("TWR-1"));
        let mut context = ticket(&key, "In Progress", StatusCategory::InProgress);
        if let Context::Ticket(ticket) = &mut context {
            ticket.discussion.comments = comments;
        }
        context
    }

    fn reviewed(comments: Vec<Message>) -> Context {
        let mut pr = pr(1, Author, Open);
        pr.unanswered = comments;
        Context::PullRequest(pr)
    }

    fn approved(second: i64) -> Context {
        let mut pr = pr(1, Author, Open);
        pr.reviewed_at = Some(time(second));
        Context::PullRequest(pr)
    }

    #[rstest]
    #[case::slack_message_after_reading(channel(&[(false, 12)]), Some((10, false)), Some(10))]
    #[case::slack_message_before_reading(channel(&[(false, 12)]), Some((13, false)), None)]
    #[case::own_reply_reads_what_came_before(
        channel(&[(false, 12), (true, 14)]),
        Some((10, false)),
        None
    )]
    #[case::message_after_own_reply(channel(&[(true, 12), (false, 14)]), None, Some(12))]
    #[case::jira_comment_never_read(commented(vec![message(false, 12)]), None, Some(5))]
    #[case::jira_comment_before_first_launch(commented(vec![message(false, 4)]), None, None)]
    #[case::review_comment(reviewed(vec![message(false, 12)]), Some((10, false)), Some(10))]
    #[case::review_without_comments(approved(12), Some((10, false)), Some(10))]
    #[case::marked_unread_without_news(channel(&[(false, 8)]), Some((10, true)), Some(10))]
    #[case::status_change_without_comments(commented(Vec::new()), None, None)]
    fn unread_follows_what_others_wrote_after_reading(
        #[case] context: Context,
        #[case] read: Option<(i64, bool)>,
        #[case] expected: Option<i64>,
    ) {
        assert_eq!(unread_in(&context, read), expected.map(time));
    }

    #[test]
    fn a_new_ticket_is_unread_until_read_and_a_note_never_is() {
        let key = assert_some!(TicketKey::parse("TWR-1"));
        let mut new = ticket(&key, "To Do", StatusCategory::ToDo);
        assert_eq!(unread_in(&new, None), Some(time(5)));
        assert_eq!(unread_in(&new, Some((9, false))), None);
        if let Context::Ticket(ticket) = &mut new {
            ticket.updated_at = time(12);
        }
        assert_eq!(
            unread_in(&new, Some((9, false))),
            None,
            "an edit after reading is not news"
        );

        let note = Context::Note(Note {
            id: NoteId("note-1".to_owned()),
            thread: None,
            text: "Ask about the tower".to_owned(),
            created_at: time(12),
        });
        assert_eq!(unread_in(&note, Some((10, true))), None);
    }

    #[test]
    fn unread_changes_no_turn_ask_or_state() {
        let context = channel(&[(false, 12)]);
        let build = |reads: &ReadState| {
            build_threads(
                &Input {
                    contexts: slice::from_ref(&context),
                    marks: &HashMap::new(),
                    waits: &HashMap::new(),
                    context_marks: &HashMap::new(),
                    shared_for_review: &HashSet::new(),
                    jira_projects: &["TWR"],
                    workflow: &WorkflowConfig::default(),
                    auto_transitions: &HashMap::new(),
                    auto_settle_on_merge: true,
                    placements: &HashMap::new(),
                    reads,
                },
                time(30),
            )
        };
        let mut unread = build(&ReadState::default());
        let read = build(&ReadState {
            since: time(20),
            contexts: HashMap::new(),
        });
        let first = assert_some!(unread.first_mut());
        assert_eq!(assert_some!(first.contexts.first()).unread, Some(time(0)));
        assert_some!(first.contexts.first_mut()).unread = None;
        assert_eq!(unread, read);
    }

    #[rstest]
    #[case::draft(Author, Draft, Passing, Pending, false, Turn::Mine)]
    #[case::unanswered(Author, Open, Passing, Pending, true, Turn::Mine)]
    #[case::changes_requested(Author, Open, Passing, ChangesRequested, false, Turn::Mine)]
    #[case::failing_checks(Author, Open, Failing, Pending, false, Turn::Mine)]
    #[case::approved(Author, Open, Passing, Approved, false, Turn::Mine)]
    #[case::awaiting_review(Author, Open, Checks::Pending, Pending, false, Turn::Theirs)]
    #[case::merged(Author, Merged, Failing, Approved, true, Turn::Done)]
    #[case::review_requested(Reviewer { requested: true }, Open, Passing, Pending, false, Turn::New)]
    #[case::review_submitted(Reviewer { requested: false }, Open, Failing, ChangesRequested, true, Turn::Theirs)]
    #[case::review_closed(Reviewer { requested: true }, Closed, Passing, Pending, false, Turn::Done)]
    fn derives_pull_request_turn(
        #[case] role: PrRole,
        #[case] state: PrState,
        #[case] checks: Checks,
        #[case] review: ReviewDecision,
        #[case] unanswered: bool,
        #[case] expected: Turn,
    ) {
        let mut pr = pr(1, role, state);
        pr.checks = checks;
        pr.review = review;
        if unanswered {
            pr.unanswered.push(message(false, 9));
        }
        let thread = single_thread(&[Context::PullRequest(pr)], &HashSet::new(), None);
        assert_eq!(thread.contexts[0].turn, expected);
        let actions = if role == Author && state == Open {
            vec![Action::ShareForReview {
                repo: "example/blocks".to_owned(),
                number: 1,
            }]
        } else {
            Vec::new()
        };
        assert_eq!(thread.actions, actions);
    }

    #[test]
    fn dm_messages_about_different_work_stay_apart_and_answer_on_their_own() {
        let first = dm("1.0", 10, Some("TWR-17"));
        let other_project = dm("2.0", 11, Some("TWR-18"));
        let unlinked = dm("3.0", 12, None);
        let same_ticket = dm("4.0", 13, Some("TWR-17"));
        let contexts = [
            ticket(&tower_key(), "Building", StatusCategory::InProgress),
            first.clone(),
            other_project,
            unlinked,
            same_ticket.clone(),
        ];
        let context_marks =
            HashMap::from([(first.key(), mark(ContextStatus::Done, Turn::New, 14))]);
        let threads = build_threads(
            &Input {
                contexts: &contexts,
                marks: &HashMap::new(),
                waits: &HashMap::new(),
                context_marks: &context_marks,
                shared_for_review: &HashSet::new(),
                jira_projects: &["TWR"],
                workflow: &WorkflowConfig::default(),
                auto_transitions: &HashMap::new(),
                auto_settle_on_merge: true,
                placements: &HashMap::new(),
                reads: &ReadState::default(),
            },
            time(20),
        );
        let mut ids = threads
            .iter()
            .map(|thread| thread.id.as_str())
            .collect::<Vec<_>>();
        ids.sort_unstable();
        assert_eq!(ids, ["slack:D-ADA/3.0", "ticket:TWR-17", "ticket:TWR-18"]);

        let tower = assert_some!(
            threads
                .iter()
                .find(|thread| thread.id == ThreadId::for_ticket(&tower_key()))
        );
        let dms = tower
            .contexts
            .iter()
            .filter(|context| matches!(context.context, Context::Slack(_)))
            .map(|context| (context.context.key(), context.turn, context.ask))
            .collect::<Vec<_>>();
        assert_eq!(
            dms,
            [
                (first.key(), Turn::Done, None),
                (same_ticket.key(), Turn::New, Some(time(13))),
            ]
        );
        // Active work stays in the inbox, open ask and all
        assert_eq!(tower.state, ThreadState::Inbox);
    }

    #[rstest]
    #[case::channel_reply(ChannelKind::Channel, false, Turn::Mine, None)]
    #[case::channel_mention(ChannelKind::Channel, true, Turn::New, Some(12))]
    #[case::direct_message(ChannelKind::DirectMessage, false, Turn::New, Some(12))]
    #[case::group_reply(ChannelKind::Group, false, Turn::Mine, None)]
    fn direct_asks_after_a_reply_are_new_again(
        #[case] kind: ChannelKind,
        #[case] mentions_me: bool,
        #[case] expected: Turn,
        #[case] ask: Option<i64>,
    ) {
        let messages = vec![
            said(false, 10, false),
            said(true, 11, false),
            said(false, 12, mentions_me),
        ];
        let thread = marked_thread(&[slack(kind, "1.0", messages)], &[]);
        assert_eq!(thread.contexts[0].turn, expected);
        assert_eq!(thread.contexts[0].ask, ask.map(time));
    }

    #[rstest]
    #[case::unanswered_mention(&[(false, 9, false), (true, 10, false), (false, 12, true)], Some(12))]
    #[case::answered_mention(&[(false, 9, true), (true, 10, false)], None)]
    #[case::mention_then_chatter(&[(false, 9, true), (false, 11, false)], Some(9))]
    #[case::no_mention(&[(false, 9, false)], None)]
    fn ticket_comments_that_mention_the_user_ask_without_moving_active_work(
        #[case] comments: &[(bool, i64, bool)],
        #[case] ask: Option<i64>,
    ) {
        let Context::Ticket(mut active) =
            ticket(&tower_key(), "Building", StatusCategory::InProgress)
        else {
            panic!("expected a ticket");
        };
        active.discussion.comments = comments
            .iter()
            .map(|&(from_me, second, mentions_me)| said(from_me, second, mentions_me))
            .collect();
        let thread = marked_thread(&[Context::Ticket(active)], &[]);
        assert_eq!(thread.contexts[0].turn, Turn::Mine);
        assert_eq!(thread.contexts[0].ask, ask.map(time));
        assert_eq!(thread.state, ThreadState::Inbox);
    }

    #[test]
    fn a_mention_on_a_ticket_others_hold_makes_the_thread_to_do() {
        let Context::Ticket(mut in_qa) = ticket(&tower_key(), "QA", StatusCategory::InProgress)
        else {
            panic!("expected a ticket");
        };
        // Jira counts a comment as an update
        in_qa.updated_at = time(16);
        in_qa.discussion.comments = vec![said(false, 16, true)];
        let contexts = [Context::Ticket(in_qa), merged_pr(1, Staging::Untracked)];
        let thread = marked_thread(&contexts, &[]);
        assert_eq!(thread.state, ThreadState::Todo);
    }

    #[rstest]
    // Waiting for approval after posting links: holds even after own follow-ups
    #[case::waiting_survives_own_follow_up(&[(true, 10), (true, 12)], ContextStatus::Waiting, Turn::Done, 11, Turn::Theirs, true)]
    #[case::answer_ends_waiting(&[(true, 10), (false, 12)], ContextStatus::Waiting, Turn::Done, 11, Turn::Mine, false)]
    #[case::done_over_unanswered(&[(true, 9), (false, 10)], ContextStatus::Done, Turn::Mine, 11, Turn::Done, true)]
    #[case::channel_chatter_keeps_done(&[(true, 9), (false, 10), (false, 12)], ContextStatus::Done, Turn::Mine, 11, Turn::Done, true)]
    #[case::own_reply_ends_needs_reply(&[(false, 9), (true, 12)], ContextStatus::NeedsReply, Turn::New, 10, Turn::Done, false)]
    fn hand_set_statuses_follow_channel_replies(
        #[case] messages: &[(bool, i64)],
        #[case] status: ContextStatus,
        #[case] auto: Turn,
        #[case] at: i64,
        #[case] expected: Turn,
        #[case] holds: bool,
    ) {
        let messages = messages
            .iter()
            .map(|&(from_me, second)| message(from_me, second))
            .collect();
        let context = slack(ChannelKind::Channel, "1.0", messages);
        let thread = marked_thread(
            slice::from_ref(&context),
            &[(&context, mark(status, auto, at))],
        );
        assert_eq!(thread.contexts[0].turn, expected);
        assert_eq!(thread.contexts[0].manual, holds.then_some(status));
    }

    #[rstest]
    #[case::channel(ChannelKind::Channel, false, Turn::Done)]
    #[case::mention(ChannelKind::Channel, true, Turn::New)]
    #[case::dm(ChannelKind::DirectMessage, false, Turn::New)]
    #[case::group_dm(ChannelKind::Group, false, Turn::Mine)]
    fn a_reply_after_done_on_my_own_message(
        #[case] kind: ChannelKind,
        #[case] mention: bool,
        #[case] expected: Turn,
    ) {
        let context = slack(
            kind,
            "1.0",
            vec![message(true, 9), said(false, 12, mention)],
        );
        let done = mark(ContextStatus::Done, Turn::Done, 10);
        let thread = marked_thread(slice::from_ref(&context), &[(&context, done)]);
        let entry = &thread.contexts[0];
        assert_eq!(entry.turn, expected);
        assert_eq!(entry.manual.is_some(), expected == Turn::Done);
        assert_eq!(entry.unread.is_some(), expected != Turn::Done);
    }

    #[test]
    fn statuses_of_sibling_conversations_stay_apart() {
        let asked = slack(ChannelKind::Channel, "1.0", vec![said(false, 10, true)]);
        let posted = slack(ChannelKind::Channel, "2.0", vec![said(true, 10, false)]);
        let contexts = [
            ticket(&tower_key(), "Building", StatusCategory::InProgress),
            asked,
            posted.clone(),
        ];
        let thread = marked_thread(
            &contexts,
            &[(&posted, mark(ContextStatus::Waiting, Turn::Done, 11))],
        );
        let turns = thread
            .contexts
            .iter()
            .map(|context| (context.turn, context.manual, context.ask.is_some()))
            .collect::<Vec<_>>();
        assert_eq!(
            turns,
            [
                (Turn::Mine, None, false),
                (Turn::New, None, true),
                (Turn::Theirs, Some(ContextStatus::Waiting), false),
            ]
        );
        assert_eq!(thread.state, ThreadState::Inbox);
    }

    #[test]
    fn taking_up_an_ask_moves_it_to_the_users_work() {
        let asked = slack(ChannelKind::Channel, "1.0", vec![said(false, 10, true)]);
        let thread = marked_thread(
            slice::from_ref(&asked),
            &[(&asked, mark(ContextStatus::NeedsReply, Turn::New, 11))],
        );
        assert_eq!(thread.contexts[0].turn, Turn::Mine);
        assert_eq!(thread.contexts[0].ask, None);
        assert_eq!(thread.state, ThreadState::Inbox);
    }
}
