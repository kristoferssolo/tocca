//! Context icons, statuses, quick-done transitions, actions, and labels.

use crate::{
    domain::{
        Action, ChannelKind, Checks, Context, ContextStatus, PrRole, PrState, PullRequest,
        ReviewDecision, SlackThread, Thread, ThreadContext, Turn,
    },
    ui::view::reading::unanswered,
};
use std::{
    borrow::Cow,
    mem::{Discriminant, discriminant},
};

/// The kinds of context a work item row shows one icon for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextIcon {
    Ticket,
    /// The user's own pull request, in a state other than merged
    PullRequest(PrState),
    /// Someone else's pull request, in a state other than merged
    Review(PrState),
    Merged,
    Slack,
    Note,
}

impl ContextIcon {
    pub const fn for_context(context: &Context) -> Self {
        match context {
            Context::Ticket(_) => Self::Ticket,
            Context::PullRequest(pr) => match (pr.state, pr.role) {
                (PrState::Merged, _) => Self::Merged,
                (state, PrRole::Reviewer { .. }) => Self::Review(state),
                (state, PrRole::Author) => Self::PullRequest(state),
            },
            Context::Slack(_) => Self::Slack,
            Context::Note(_) => Self::Note,
        }
    }

    /// The theme color name behind [`Self::app_class`], such as `slack`.
    pub const fn tint(self) -> &'static str {
        match self {
            Self::Ticket => "jira",
            Self::PullRequest(state) | Self::Review(state) => match state {
                PrState::Draft => "pr-draft",
                PrState::Open => "pr-open",
                PrState::Merged => "pr-merged",
                PrState::Closed => "pr-closed",
            },
            Self::Merged => "pr-merged",
            Self::Slack => "slack",
            Self::Note => "note",
        }
    }

    /// The text color of the app the context comes from, so rows show their
    /// sources at a glance. Pull requests take GitHub's color for their
    /// state instead: draft, open, merged, or closed.
    pub const fn app_class(self) -> &'static str {
        match self {
            Self::Ticket => "text-jira",
            Self::PullRequest(state) | Self::Review(state) => match state {
                PrState::Draft => "text-pr-draft",
                PrState::Open => "text-pr-open",
                PrState::Merged => "text-pr-merged",
                PrState::Closed => "text-pr-closed",
            },
            Self::Merged => "text-pr-merged",
            Self::Slack => "text-slack",
            Self::Note => "text-note",
        }
    }
}

/// One source icon on a collapsed work item row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowIcon {
    pub icon: ContextIcon,
    /// Some context of this kind is the user's move.
    pub mine: bool,
    pub label: Cow<'static, str>,
}

/// One icon per kind of context, in thread order. Several pull requests share
/// one icon, which is lit when any of them is the user's move.
pub fn row_icons(thread: &Thread) -> Vec<RowIcon> {
    let mut kinds: [Option<Discriminant<Context>>; 4] = [None; 4];
    let mut icons: Vec<RowIcon> = Vec::with_capacity(thread.contexts.len().min(4));
    for thread_context in &thread.contexts {
        let mine = thread_context.turn == Turn::Mine;
        let kind = discriminant(&thread_context.context);
        let existing = kinds
            .iter()
            .take(icons.len())
            .position(|seen| *seen == Some(kind));
        match existing.and_then(|index| icons.get_mut(index)) {
            Some(icon) if mine && !icon.mine => *icon = row_icon(thread_context, mine),
            Some(_) => {}
            None => {
                if let Some(slot) = kinds.get_mut(icons.len()) {
                    *slot = Some(kind);
                }
                icons.push(row_icon(thread_context, mine));
            }
        }
    }
    icons
}

fn row_icon(context: &ThreadContext, mine: bool) -> RowIcon {
    RowIcon {
        icon: ContextIcon::for_context(&context.context),
        mine,
        label: context_status(context),
    }
}

/// A context's status: the one the user set, else [`status`].
pub fn context_status(context: &ThreadContext) -> Cow<'static, str> {
    context.manual.map_or_else(
        || status(&context.context),
        |manual| Cow::Borrowed(status_label(manual)),
    )
}

pub const fn status_label(status: ContextStatus) -> &'static str {
    match status {
        ContextStatus::NeedsReply => "Needs reply",
        ContextStatus::Waiting => "Waiting",
        ContextStatus::Done => "Done",
    }
}

/// What the quick Done button beside a context's status does, from the
/// status the user set and whether the context is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickDone {
    /// Sets the status to Done by hand
    Mark,
    /// Hands a Done the user set back to tocca
    Unmark,
    /// tocca already derives Done, so a click has nothing to set
    AutoDone,
}

impl QuickDone {
    pub const fn new(manual: Option<ContextStatus>, done: bool) -> Self {
        match manual {
            Some(ContextStatus::Done) => Self::Unmark,
            None if done => Self::AutoDone,
            _ => Self::Mark,
        }
    }

    /// The context is done, so the button shows as active.
    pub const fn active(self) -> bool {
        !matches!(self, Self::Mark)
    }

    /// A click changes the status; not when tocca already derives Done.
    pub const fn clickable(self) -> bool {
        !matches!(self, Self::AutoDone)
    }

    /// What a click passes to `set_status`: Done, or `None` to hand the
    /// status back to tocca.
    pub const fn sets(self) -> Option<ContextStatus> {
        match self {
            Self::Mark => Some(ContextStatus::Done),
            Self::Unmark | Self::AutoDone => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Mark => "Mark done",
            Self::Unmark => "Back to auto",
            Self::AutoDone => "Done automatically",
        }
    }
}

/// The muted status beside a context's name.
pub fn status(context: &Context) -> Cow<'static, str> {
    match context {
        Context::Ticket(ticket) => Cow::Owned(ticket.status.clone()),
        Context::PullRequest(pr) => pull_request_status(pr),
        Context::Slack(slack) => match slack.kind {
            ChannelKind::DirectMessage => Cow::Borrowed("Direct message"),
            ChannelKind::Group => Cow::Borrowed("Group"),
            ChannelKind::Channel => match unanswered(slack).len() {
                0 => Cow::Borrowed("Answered"),
                1 => Cow::Borrowed("1 unanswered"),
                count => Cow::Owned(format!("{count} unanswered")),
            },
        },
        Context::Note(_) => Cow::Borrowed("Note"),
    }
}

fn pull_request_status(pr: &PullRequest) -> Cow<'static, str> {
    let state = match pr.state {
        PrState::Draft => "Draft",
        PrState::Open => "Open",
        PrState::Merged => return Cow::Borrowed("Merged"),
        PrState::Closed => return Cow::Borrowed("Closed"),
    };
    let detail = match (pr.role, pr.review, pr.checks) {
        (PrRole::Reviewer { requested: true }, _, _) => "review requested",
        (_, ReviewDecision::ChangesRequested, _) => "changes requested",
        (_, _, Checks::Failing) => "checks failing",
        (_, ReviewDecision::Approved, _) => "approved",
        (_, _, Checks::Pending) => "checks running",
        (_, _, Checks::Passing) => "checks passed",
        (_, _, Checks::None) => return Cow::Borrowed(state),
    };
    Cow::Owned(format!("{state}, {detail}"))
}

/// The one-click fix offered for `context`, if any.
pub fn context_action<'a>(context: &Context, actions: &'a [Action]) -> Option<&'a Action> {
    actions.iter().find(|action| acts_on(action, context))
}

/// What finishes `context` while it is the user's draft, its stack first.
pub fn ready_actions(thread: &Thread, context: &Context) -> Vec<Action> {
    thread
        .ready
        .iter()
        .filter(|action| acts_on(action, context))
        .cloned()
        .collect()
}

fn acts_on(action: &Action, context: &Context) -> bool {
    match (action, context) {
        (Action::TransitionTicket { key, .. }, Context::Ticket(ticket)) => *key == ticket.key,
        (
            Action::ShareForReview { repo, number } | Action::ChangeReviewers { repo, number, .. },
            Context::PullRequest(pr),
        ) => *repo == pr.repo && *number == pr.number,
        (
            Action::ShareStack { repo, numbers } | Action::MarkReady { repo, numbers, .. },
            Context::PullRequest(pr),
        ) => *repo == pr.repo && numbers.contains(&pr.number),
        _ => false,
    }
}

/// The button text of a one-click fix.
pub fn action_label(action: &Action) -> String {
    match action {
        Action::TransitionTicket { to_status, .. } => format!("Move to {to_status}"),
        Action::ShareForReview { .. } => "Share for review".to_owned(),
        Action::ShareStack { numbers, .. } => format!("Share stack ({})", numbers.len()),
        Action::MarkReady {
            numbers,
            share,
            reviewers,
            ..
        } => {
            let what = if numbers.len() > 1 {
                "Mark stack ready"
            } else {
                "Mark ready"
            };
            let then = match (reviewers.ask.len(), share) {
                (0, false) => String::new(),
                (0, true) => " and share".to_owned(),
                (asked, false) => format!(" and ask {asked}"),
                (asked, true) => format!(", ask {asked}, and share"),
            };
            match numbers.len() {
                count @ 2.. => format!("{what}{then} ({count})"),
                _ => format!("{what}{then}"),
            }
        }
        Action::ChangeReviewers { .. } => "Update reviewers".to_owned(),
    }
}

/// The short key beside a work item's title: its ticket key, else the number
/// of its first pull request.
pub fn key(thread: &Thread) -> Option<Cow<'_, str>> {
    let contexts = || thread.contexts.iter().map(|context| &context.context);
    contexts()
        .find_map(|context| match context {
            Context::Ticket(ticket) => Some(Cow::Borrowed(ticket.key.as_str())),
            Context::PullRequest(PullRequest { ticket, .. })
            | Context::Slack(SlackThread { ticket, .. }) => {
                ticket.as_ref().map(|key| Cow::Borrowed(key.as_str()))
            }
            Context::Note(_) => None,
        })
        .or_else(|| {
            contexts().find_map(|context| match context {
                Context::PullRequest(pr) => Some(Cow::Owned(format!("#{}", pr.number))),
                _ => None,
            })
        })
}

/// The page of the ticket or pull request that [`key`] names, unless the work
/// item only mentions that ticket.
pub fn key_url(thread: &Thread) -> Option<&str> {
    let key = key(thread)?;
    thread
        .contexts
        .iter()
        .map(|context| &context.context)
        .find(|context| match context {
            Context::Ticket(ticket) => ticket.key.as_str() == key,
            Context::PullRequest(pr) => format!("#{}", pr.number) == key,
            Context::Slack(_) | Context::Note(_) => false,
        })
        .and_then(context_url)
}

/// `acme/ledger-api` becomes `ledger-api`.
pub fn repo_name(repo: &str) -> &str {
    repo.rsplit('/').next().unwrap_or(repo)
}

pub(super) fn channel_label(slack: &SlackThread) -> String {
    match slack.kind {
        ChannelKind::Channel => format!("#{}", slack.channel_name),
        ChannelKind::DirectMessage | ChannelKind::Group => slack.channel_name.clone(),
    }
}

/// Where a context lives, for the line above its conversation.
pub fn place(context: &Context) -> String {
    match context {
        Context::Ticket(ticket) if ticket.unavailable.is_some() => ticket.key.to_string(),
        Context::Ticket(ticket) => format!("{} · {}", ticket.key, ticket.summary),
        Context::PullRequest(pr) => {
            let place = format!("{}#{} · {}", repo_name(&pr.repo), pr.number, pr.title);
            match pr.role {
                PrRole::Reviewer { .. } => format!("{place} · {}", pr.author.name),
                PrRole::Author => place,
            }
        }
        Context::Slack(slack) => channel_label(slack),
        Context::Note(_) => "Note".to_owned(),
    }
}

/// The address that opens a context where it lives. Notes live only here.
pub fn context_url(context: &Context) -> Option<&str> {
    match context {
        Context::Ticket(ticket) => Some(&ticket.url),
        Context::PullRequest(pr) => Some(&pr.url),
        Context::Slack(slack) => Some(&slack.permalink),
        Context::Note(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::view::tests::fixture;
    use claims::assert_some;
    use rstest::rstest;

    #[rstest]
    #[case::set_waiting(
        Some(ContextStatus::Waiting),
        false,
        QuickDone::Mark,
        Some(ContextStatus::Done)
    )]
    #[case::set_done(Some(ContextStatus::Done), true, QuickDone::Unmark, None)]
    #[case::derived_done(None, true, QuickDone::AutoDone, None)]
    fn quick_done_marks_done_or_hands_a_set_done_back(
        #[case] manual: Option<ContextStatus>,
        #[case] done: bool,
        #[case] expected: QuickDone,
        #[case] sets: Option<ContextStatus>,
    ) {
        let quick = QuickDone::new(manual, done);
        assert_eq!(quick, expected);
        assert_eq!(quick.sets(), sets);
    }

    #[test]
    fn keys_prefer_the_ticket_then_the_pull_request() {
        let shown = |thread: &Thread| {
            let key = key(thread).map(Cow::into_owned);
            (key, key_url(thread).map(str::to_owned))
        };
        let linked = |key: &str, url: &str| (Some(key.to_owned()), Some(url.to_owned()));
        let mut holds = fixture("Payment holds API");
        assert_eq!(
            shown(&holds),
            linked(
                "ORB-2108",
                "https://brightmoor.jira.example/browse/ORB-2108"
            )
        );
        holds
            .contexts
            .retain(|context| !matches!(context.context, Context::Ticket(_)));
        assert_eq!(shown(&holds), (Some("ORB-2108".to_owned()), None));

        let retry = fixture("Retry failed webhook deliveries");
        let url = retry
            .contexts
            .iter()
            .find(|context| matches!(context.context, Context::PullRequest(_)))
            .and_then(|context| context_url(&context.context));
        assert_eq!(shown(&retry), linked("#88", assert_some!(url)));
        assert_eq!(shown(&fixture("Dace, QA environment data")), (None, None));
    }

    #[test]
    fn row_icons_light_only_the_users_moves() {
        let icons = row_icons(&fixture("Invoice PDF footer"));
        let lit = icons
            .iter()
            .map(|icon| (icon.icon, icon.mine))
            .collect::<Vec<_>>();
        assert_eq!(
            lit,
            [(ContextIcon::Ticket, true), (ContextIcon::Merged, false)]
        );
    }

    #[test]
    fn actions_attach_to_the_matching_context() {
        let thread = fixture("Payment holds API");
        let labels = thread
            .contexts
            .iter()
            .map(|context| context_action(&context.context, &thread.actions).map(action_label))
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            [
                Some("Move to In review".to_owned()),
                Some("Share for review".to_owned()),
                None,
                None
            ]
        );
        let other = fixture("Invoice PDF footer");
        let foreign = assert_some!(other.contexts.first());
        assert_eq!(context_action(&foreign.context, &thread.actions), None);
    }

    #[test]
    fn a_stack_share_replaces_each_members_own_share() {
        let thread = fixture("Hold expiry");
        let labels = thread
            .contexts
            .iter()
            .map(|context| context_action(&context.context, &thread.actions).map(action_label))
            .collect::<Vec<_>>();
        let stack = Some("Share stack (2)".to_owned());
        assert_eq!(labels, [None, stack.clone(), stack]);
    }
}
