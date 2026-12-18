//! Sync status formatting, animation replay phases, and undo toasts.

use crate::{
    api::SourceStatus,
    domain::{ChannelKind, Context, ContextStatus, ThreadId},
    ui::time,
};
use jiff::Timestamp;
use std::fmt::Write;

/// The outline's sync status: `Syncing…` while a refresh runs or a source
/// has not synced yet, the sources whose last sync failed, or the age of the
/// oldest sync. `None` when no source is configured.
#[must_use]
pub fn sync_label(sources: &[SourceStatus], syncing: bool, now: Timestamp) -> Option<String> {
    let mut configured = sources.iter().filter(|source| source.configured).peekable();
    configured.peek()?;
    if syncing {
        return Some("Syncing…".to_owned());
    }
    let mut failed = String::new();
    let mut oldest: Option<Option<Timestamp>> = None;
    for source in configured {
        if source.last_error.is_some() {
            if !failed.is_empty() {
                failed.push_str(", ");
            }
            failed.push_str(&source.name);
        } else if failed.is_empty() {
            oldest = Some(match oldest {
                Some(current) => current.min(source.last_synced_at),
                None => source.last_synced_at,
            });
        }
    }
    if !failed.is_empty() {
        failed.push_str(" sync failed");
        return Some(failed);
    }
    let Some(oldest) = oldest.flatten() else {
        return Some("Syncing…".to_owned());
    };
    let age = time::age(oldest, now);
    Some(if age == "0m" {
        "Synced just now".to_owned()
    } else {
        format!("Synced {age} ago")
    })
}

/// Every source's last sync error, one per line, for a tooltip.
#[must_use]
pub fn sync_errors(sources: &[SourceStatus]) -> String {
    let mut out = String::new();
    for source in sources {
        let Some(error) = source.last_error.as_ref() else {
            continue;
        };
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = write!(out, "{}: {error}", source.name);
    }
    out
}

/// Which of two identical CSS animations an element runs. Switching from one
/// to the other restarts the animation, which re-adding the same class does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    /// Nothing has changed yet, so nothing animates on first render.
    #[default]
    Idle,
    A,
    B,
}

impl Phase {
    /// `a` or `b` for the current phase, empty while idle.
    #[must_use]
    pub const fn class(self, a: &'static str, b: &'static str) -> &'static str {
        match self {
            Self::Idle => "",
            Self::A => a,
            Self::B => b,
        }
    }

    const fn flip(self) -> Self {
        match self {
            Self::Idle | Self::B => Self::A,
            Self::A => Self::B,
        }
    }
}

/// Remembers a rendered value and flips its [`Phase`] each time it changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replay<T> {
    value: T,
    phase: Phase,
}

impl<T: PartialEq> Replay<T> {
    #[must_use]
    pub const fn new(value: T) -> Self {
        Self {
            value,
            phase: Phase::Idle,
        }
    }

    /// Records the value of this render and returns the phase to show.
    pub fn observe(&mut self, value: T) -> Phase {
        if value != self.value {
            self.value = value;
            self.phase = self.phase.flip();
        }
        self.phase
    }
}

/// What Undo on the toast takes back
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Undo {
    /// Returns the work item to the inbox
    Item(ThreadId),
    /// Gives the source with the key `context` the status it had before Done:
    /// the one the user set by hand, or else what tocca makes of it
    Source {
        context: String,
        restores: Option<ContextStatus>,
    },
}

/// The Undo toast at the bottom of the window. A hidden toast keeps its text
/// so it can fade out with it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Toast {
    /// Counts toasts, so a timer started for an older one leaves a newer one up.
    pub serial: u64,
    pub text: String,
    /// What brings back the work that was put away, when a rule says
    pub returns: Option<&'static str>,
    pub undo: Option<Undo>,
    pub visible: bool,
}

impl Toast {
    /// Shows `text` and what `returns` the work, and returns the serial to
    /// [`Self::expire`] it with.
    pub fn show(&mut self, text: String, returns: Option<&'static str>, undo: Undo) -> u64 {
        self.serial = self.serial.wrapping_add(1);
        self.text = text;
        self.returns = returns;
        self.undo = Some(undo);
        self.visible = true;
        self.serial
    }

    /// Hides the toast if it is still the one numbered `serial`.
    pub const fn expire(&mut self, serial: u64) {
        if self.serial == serial {
            self.visible = false;
        }
    }

    /// Hides the toast and returns what to undo, if it is showing.
    pub fn undo(&mut self) -> Option<Undo> {
        if !self.visible {
            return None;
        }
        self.visible = false;
        self.undo.clone()
    }
}

/// What brings a whole work item back after the user is done with it
pub const ITEM_RETURNS: &str = "Back when something new asks you";
/// What ends a wait set by hand
pub const WAIT_RETURNS: &str = "Back when someone replies or reviews";
/// What ends a snooze
pub const SNOOZE_RETURNS: &str = "Back at that time, whatever happens";

/// What brings `context` back after the user marks it done. A note takes no
/// such mark.
#[must_use]
pub const fn source_returns(context: &Context) -> Option<&'static str> {
    match context {
        Context::Slack(slack) => Some(match slack.kind {
            ChannelKind::Channel => "Back when someone @mentions you there",
            ChannelKind::DirectMessage | ChannelKind::Group => "Back when someone writes there",
        }),
        Context::PullRequest(_) => Some("Back when someone comments or its review changes"),
        Context::Ticket(_) => Some("Back when someone comments or its status changes"),
        Context::Note(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{domain::NoteId, fixtures, ui::view::tests::ts};
    use rstest::rstest;

    #[test]
    fn replay_alternates_only_when_the_value_changes() {
        let mut replay = Replay::new(3_usize);
        let phases = [3, 4, 4, 5, 2, 2]
            .into_iter()
            .map(|count| replay.observe(count))
            .collect::<Vec<_>>();
        assert_eq!(
            phases,
            [
                Phase::Idle,
                Phase::A,
                Phase::A,
                Phase::B,
                Phase::A,
                Phase::A
            ]
        );
    }

    /// The engine keeps a channel conversation quiet until a mention, and
    /// lets any reply reopen a direct or group conversation.
    #[rstest]
    #[case::channel(ChannelKind::Channel, "Back when someone @mentions you there")]
    #[case::direct_message(ChannelKind::DirectMessage, "Back when someone writes there")]
    #[case::group(ChannelKind::Group, "Back when someone writes there")]
    fn a_done_slack_source_says_what_brings_it_back(
        #[case] kind: ChannelKind,
        #[case] returns: &str,
    ) {
        let slack = fixtures::builders::slack("proj-payments", kind, Vec::new(), None);
        assert_eq!(source_returns(&Context::Slack(slack)), Some(returns));
    }

    #[test]
    fn toast_expires_matching_serial_and_undoes_once() {
        let one = ThreadId::for_note(&NoteId("1".to_owned()));
        let two = ThreadId::for_note(&NoteId("2".to_owned()));
        let mut toast = Toast::default();
        let first = toast.show("Done with one".to_owned(), None, Undo::Item(one));
        let second = toast.show(
            "Done with two".to_owned(),
            Some(ITEM_RETURNS),
            Undo::Item(two.clone()),
        );
        toast.expire(first);
        assert!(toast.visible);
        assert_eq!(toast.text, "Done with two");
        assert_eq!(toast.returns, Some(ITEM_RETURNS));
        assert_eq!(toast.undo(), Some(Undo::Item(two)));
        assert_eq!(toast.undo(), None);

        let source = Undo::Source {
            context: "slack:C1:1.0".to_owned(),
            restores: None,
        };
        let third = toast.show("Snoozed until tomorrow".to_owned(), None, source);
        toast.expire(second);
        assert!(toast.visible);
        toast.expire(third);
        assert!(!toast.visible);
        assert_eq!(toast.text, "Snoozed until tomorrow");
        assert_eq!(toast.undo(), None);
    }

    fn source(
        name: &str,
        configured: bool,
        synced: Option<&str>,
        error: Option<&str>,
    ) -> SourceStatus {
        SourceStatus {
            name: name.to_owned(),
            configured,
            last_synced_at: synced.map(ts),
            last_error: error.map(ToOwned::to_owned),
        }
    }

    #[rstest]
    #[case::nothing_configured(vec![source("Jira", false, None, None)], false, None)]
    #[case::refresh_running(
        vec![source("Jira", true, Some("2026-12-10T11:00:00Z"), Some("timeout"))],
        true,
        Some("Syncing…")
    )]
    #[case::first_sync_pending(
        vec![source("Jira", true, None, None), source("GitHub", true, Some("2026-12-10T11:00:00Z"), None)],
        false,
        Some("Syncing…")
    )]
    #[case::failures_name_the_sources(
        vec![
            source("Jira", true, Some("2026-12-10T11:00:00Z"), Some("timeout")),
            source("GitHub", true, Some("2026-12-10T11:00:00Z"), Some("rate limited")),
            source("Slack", false, None, Some("stale")),
        ],
        false,
        Some("Jira, GitHub sync failed")
    )]
    #[case::oldest_sync(
        vec![
            source("Jira", true, Some("2026-12-10T11:55:00Z"), None),
            source("GitHub", true, Some("2026-12-10T11:00:00Z"), None),
            source("Slack", false, None, None),
        ],
        false,
        Some("Synced 1h ago")
    )]
    #[case::just_now(vec![source("Jira", true, Some("2026-12-10T11:59:40Z"), None)], false, Some("Synced just now"))]
    fn sync_label_summarizes_configured_sources(
        #[case] sources: Vec<SourceStatus>,
        #[case] syncing: bool,
        #[case] expected: Option<&str>,
    ) {
        assert_eq!(
            sync_label(&sources, syncing, ts("2026-12-10T12:00:00Z")).as_deref(),
            expected
        );
    }
}
