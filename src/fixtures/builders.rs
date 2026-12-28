//! Constructors that keep the fixture threads short.

use crate::domain::{
    ChannelKind, Checks, Context, Discussion, LinkDirection, LinkType, Message, Person, PrRole,
    PrState, PullRequest, RelatedTicket, Relations, ReviewDecision, SlackThread, Staging,
    StatusCategory, Thread, ThreadContext, ThreadId, ThreadState, Ticket, TicketKey, TicketLink,
    Turn,
};
use jiff::{SignedDuration, Timestamp};

pub const ORG: &str = "brightmoor";

/// Turns "this long ago" into timestamps. Out-of-range results clamp to
/// `now`, which only a clock near `Timestamp::MIN` or `MAX` could produce.
#[derive(Clone, Copy)]
pub struct Clock(pub Timestamp);

impl Clock {
    pub fn mins_ago(self, minutes: i64) -> Timestamp {
        self.0
            .checked_sub(SignedDuration::from_mins(minutes))
            .unwrap_or(self.0)
    }

    pub fn hours_ago(self, hours: i64) -> Timestamp {
        self.0
            .checked_sub(SignedDuration::from_hours(hours))
            .unwrap_or(self.0)
    }

    pub fn hours_ahead(self, hours: i64) -> Timestamp {
        self.0
            .checked_add(SignedDuration::from_hours(hours))
            .unwrap_or(self.0)
    }
}

pub fn person(id: &str, name: &str) -> Person {
    Person {
        id: id.to_owned(),
        name: name.to_owned(),
    }
}

pub fn me() -> Person {
    person("me", "Me")
}

pub fn rihards() -> Person {
    person("rihards", "Rihards")
}

pub fn elza() -> Person {
    person("elza", "Elza")
}

pub fn dace() -> Person {
    person("dace", "Dace")
}

pub fn edgars() -> Person {
    person("edgars", "Edgars")
}

pub fn anete() -> Person {
    person("anete", "Anete")
}

pub fn message(author: &Person, text: &str, at: Timestamp) -> Message {
    Message {
        author: author.clone(),
        from_me: author.id == "me",
        text: text.to_owned(),
        at,
        url: None,
        mentions_me: author.id != me().id && text.contains(&format!("@{}", me().name)),
    }
}

pub const fn mine(context: Context) -> ThreadContext {
    ThreadContext {
        context,
        turn: Turn::Mine,
        manual: None,
        ask: None,
        placed: None,
        unread: None,
    }
}

pub const fn theirs(context: Context) -> ThreadContext {
    ThreadContext {
        context,
        turn: Turn::Theirs,
        manual: None,
        ask: None,
        placed: None,
        unread: None,
    }
}

pub fn thread(
    id: ThreadId,
    title: &str,
    project: Option<&str>,
    contexts: Vec<ThreadContext>,
    state: ThreadState,
) -> Thread {
    let updated_at = contexts
        .iter()
        .filter_map(|context| updated_at(&context.context))
        .max()
        .unwrap_or(Timestamp::UNIX_EPOCH);
    Thread {
        id,
        title: title.to_owned(),
        project: project.map(str::to_owned),
        contexts,
        state,
        actions: Vec::new(),
        automatic: Vec::new(),
        ready: Vec::new(),
        waiting: None,
        asked: None,
        updated_at,
    }
}

/// When a context last changed, as the sidebar sorts and ages threads.
pub fn updated_at(context: &Context) -> Option<Timestamp> {
    match context {
        Context::Ticket(ticket) => Some(ticket.updated_at),
        Context::PullRequest(pr) => Some(pr.updated_at),
        Context::Slack(slack) => slack.messages.last().map(|message| message.at),
        Context::Note(note) => Some(note.created_at),
    }
}

pub fn ticket(
    key: &TicketKey,
    summary: &str,
    (status, category): (&str, StatusCategory),
    updated_at: Timestamp,
) -> Context {
    Context::Ticket(Ticket {
        key: key.clone(),
        summary: summary.to_owned(),
        status: status.to_owned(),
        category,
        url: format!("https://brightmoor.jira.example/browse/{key}"),
        updated_at,
        discussion: Discussion::default(),
        relations: Relations::default(),
        not_mine: false,
        unavailable: None,
    })
}

/// Another ticket, for relations
pub fn related(
    key: &str,
    summary: &str,
    (status, category): (&str, StatusCategory),
) -> Option<RelatedTicket> {
    let key = TicketKey::parse(key)?;
    Some(RelatedTicket {
        url: format!("https://brightmoor.jira.example/browse/{key}"),
        key,
        summary: summary.to_owned(),
        status: status.to_owned(),
        category: Some(category),
    })
}

/// A link of Jira's standard `Blocks` type. On the inward side, `other`
/// blocks the ticket.
pub fn blocks_link(id: &str, direction: LinkDirection, other: RelatedTicket) -> TicketLink {
    TicketLink {
        id: id.to_owned(),
        kind: LinkType {
            name: "Blocks".to_owned(),
            inward: "is blocked by".to_owned(),
            outward: "blocks".to_owned(),
        },
        direction,
        other,
    }
}

/// An open pull request by `author` with passing checks and no review yet;
/// fixtures override the fields they care about.
pub fn pull_request(
    (repo, number): (&str, u64),
    title: &str,
    author: Person,
    updated_at: Timestamp,
) -> PullRequest {
    PullRequest {
        repo: format!("{ORG}/{repo}"),
        number,
        title: title.to_owned(),
        url: format!("https://github.com/{ORG}/{repo}/pull/{number}"),
        description: String::new(),
        role: if author.id == "me" {
            PrRole::Author
        } else {
            PrRole::Reviewer { requested: true }
        },
        author,
        state: PrState::Open,
        checks: Checks::Passing,
        review: ReviewDecision::Pending,
        unanswered: Vec::new(),
        reviewers: Vec::new(),
        reviewed_at: None,
        approved_by_me: false,
        my_reviewed_at: None,
        ticket: None,
        updated_at,
        merged_at: None,
        head_branch: String::new(),
        base_branch: String::new(),
        staging: Staging::Untracked,
    }
}

/// A standalone Slack thread titled after its first message.
pub fn slack_thread(
    channel: &str,
    kind: ChannelKind,
    messages: Vec<Message>,
    turn: Turn,
    state: ThreadState,
) -> Thread {
    let slack = slack(channel, kind, messages, None);
    let title = slack
        .messages
        .first()
        .map_or_else(String::new, |first| first.text.clone());
    let project = match kind {
        ChannelKind::Channel => channel,
        ChannelKind::DirectMessage => "DM",
        ChannelKind::Group => "Group",
    };
    thread(
        ThreadId::for_slack_thread(&slack.channel_id, &slack.thread_ts),
        &title,
        Some(project),
        vec![ThreadContext {
            context: Context::Slack(slack),
            turn,
            manual: None,
            ask: None,
            placed: None,
            unread: None,
        }],
        state,
    )
}

pub fn slack(
    channel: &str,
    kind: ChannelKind,
    messages: Vec<Message>,
    ticket: Option<TicketKey>,
) -> SlackThread {
    let channel_id = format!("C{}", channel.replace([' ', ','], ""));
    let thread_ts = messages
        .first()
        .map_or(0, |first| first.at.as_second())
        .to_string();
    SlackThread {
        skipped: 0,
        skipped_mention_at: None,
        permalink: format!("https://brightmoor.slack.example/archives/{channel_id}/p{thread_ts}"),
        channel_id,
        channel_name: channel.to_owned(),
        kind,
        thread_ts,
        messages,
        ticket,
    }
}
