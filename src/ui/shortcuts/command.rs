//! Actions that keyboard shortcuts can run and how they are grouped in
//! Settings.

use crate::ui::shortcuts::keymap::Chord;
use serde::{Deserialize, Serialize};
use strum::{EnumIter, IntoEnumIterator};

/// A heading in the keybindings section, and the actions under it
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumIter)]
pub enum Group {
    Move,
    Item,
    GoTo,
    Standup,
    App,
}

impl Group {
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Move => "Move",
            Self::Item => "Work item",
            Self::GoTo => "Go to",
            Self::Standup => "Standup draft",
            Self::App => "App",
        }
    }

    pub fn commands(self) -> impl Iterator<Item = Command> {
        Command::iter().filter(move |command| command.meta().group == self)
    }
}

/// What Settings shows for an action, and the key it starts with
#[derive(Debug, Clone, Copy)]
struct CommandMeta {
    group: Group,
    label: &'static str,
    key: Option<&'static str>,
    aliases: &'static [&'static str],
    repeats: bool,
}

impl CommandMeta {
    const fn new(group: Group, label: &'static str) -> Self {
        Self {
            group,
            label,
            key: None,
            aliases: &[],
            repeats: false,
        }
    }

    const fn key(mut self, key: &'static str) -> Self {
        self.key = Some(key);
        self
    }

    const fn aliases(mut self, aliases: &'static [&'static str]) -> Self {
        self.aliases = aliases;
        self
    }

    const fn repeats(mut self) -> Self {
        self.repeats = true;
        self
    }
}

/// An action a key can run, in the order the keybindings section lists them.
/// The serialized names are stored, so they must not change.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, EnumIter,
)]
#[serde(rename_all = "kebab-case")]
pub enum Command {
    NextItem,
    PreviousItem,
    ToggleItem,
    NextTab,
    PreviousTab,
    Start,
    Settle,
    Snooze,
    Wait,
    Reopen,
    Pin,
    ToggleRead,
    TabDone,
    OpenInBrowser,
    AddNote,
    Attention,
    MyWork,
    Todo,
    Unread,
    Reviews,
    MyPrs,
    Waiting,
    Snoozed,
    Settled,
    Search,
    NewNote,
    UnreadOnly,
    MarkAllRead,
    Undo,
    Refresh,
    DraftStandup,
    SaveStandup,
    CopyStandup,
    RedraftStandup,
    CloseStandup,
    LeftSidebar,
    RightSidebar,
    Settings,
    Keybindings,
}

impl Command {
    /// A standup draft runs Claude or Codex, so it waits for the user to choose
    /// a key. The keys for an open draft hold the main modifier, as they have to
    /// work while the user types in it.
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per command, so it grows with them"
    )]
    const fn meta(self) -> CommandMeta {
        match self {
            Self::NextItem => CommandMeta::new(Group::Move, "Next item")
                .key("j")
                .aliases(&["down"])
                .repeats(),
            Self::PreviousItem => CommandMeta::new(Group::Move, "Previous item")
                .key("k")
                .aliases(&["up"])
                .repeats(),
            Self::ToggleItem => CommandMeta::new(Group::Move, "Open or close item")
                .key("o")
                .aliases(&["expand", "collapse"]),
            Self::NextTab => CommandMeta::new(Group::Move, "Next step or tab")
                .key("]")
                .repeats(),
            Self::PreviousTab => CommandMeta::new(Group::Move, "Previous step or tab")
                .key("[")
                .repeats(),
            Self::Start => CommandMeta::new(Group::Item, "Start")
                .key("t")
                .aliases(&["begin", "in progress"]),
            Self::Settle => CommandMeta::new(Group::Item, "Settle")
                .key("e")
                .aliases(&["archive"]),
            Self::Snooze => CommandMeta::new(Group::Item, "Snooze")
                .key("s")
                .aliases(&["later", "remind"]),
            Self::Wait => CommandMeta::new(Group::Item, "Wait on someone else")
                .key("w")
                .aliases(&["waiting", "blocked"]),
            Self::Reopen => CommandMeta::new(Group::Item, "Back to inbox")
                .key("r")
                .aliases(&["reopen", "unsettle", "unsnooze", "unwait"]),
            Self::Pin => CommandMeta::new(Group::Item, "Pin or unpin").key("p"),
            Self::ToggleRead => CommandMeta::new(Group::Item, "Mark read or unread").key("u"),
            Self::TabDone => CommandMeta::new(Group::Item, "Mark step or tab done").key("d"),
            Self::OpenInBrowser => CommandMeta::new(Group::Item, "Open in browser")
                .key("g")
                .aliases(&["link", "url", "web"]),
            Self::AddNote => CommandMeta::new(Group::Item, "Add a note")
                .key("c")
                .aliases(&["comment"]),
            Self::Attention => CommandMeta::new(Group::GoTo, "Your move")
                .key("0")
                .aliases(&["inbox", "home", "needs attention"]),
            Self::MyWork => CommandMeta::new(Group::GoTo, "My work").key("1"),
            Self::Todo => CommandMeta::new(Group::GoTo, "Todo").key("2"),
            Self::Unread => CommandMeta::new(Group::GoTo, "Unread").key("3"),
            Self::Reviews => CommandMeta::new(Group::GoTo, "PR reviews")
                .key("4")
                .aliases(&["pull requests", "github"]),
            Self::MyPrs => CommandMeta::new(Group::GoTo, "My PRs")
                .key("5")
                .aliases(&["pull requests", "github"]),
            Self::Waiting => CommandMeta::new(Group::GoTo, "Their move")
                .key("6")
                .aliases(&["waiting"]),
            Self::Snoozed => CommandMeta::new(Group::GoTo, "Snoozed").key("7"),
            Self::Settled => CommandMeta::new(Group::GoTo, "Settled").key("8"),
            Self::Search => CommandMeta::new(Group::App, "Search")
                .key("/")
                .aliases(&["find", "filter"]),
            Self::NewNote => CommandMeta::new(Group::App, "New note").key("n"),
            Self::UnreadOnly => CommandMeta::new(Group::App, "Show only unread")
                .key("f")
                .aliases(&["filter"]),
            Self::MarkAllRead => CommandMeta::new(Group::App, "Mark all read").key("shift+u"),
            Self::Undo => CommandMeta::new(Group::App, "Undo").key("z"),
            Self::Refresh => CommandMeta::new(Group::App, "Refresh")
                .key("shift+r")
                .aliases(&["sync", "reload", "fetch"]),
            Self::DraftStandup => {
                CommandMeta::new(Group::Standup, "Draft standup").aliases(&["standup"])
            }
            Self::SaveStandup => CommandMeta::new(Group::Standup, "Save draft")
                .key("mod+s")
                .aliases(&["standup"]),
            Self::CopyStandup => CommandMeta::new(Group::Standup, "Copy draft")
                .key("mod+shift+c")
                .aliases(&["standup"]),
            Self::RedraftStandup => CommandMeta::new(Group::Standup, "Draft again")
                .key("mod+shift+d")
                .aliases(&["standup"]),
            Self::CloseStandup => CommandMeta::new(Group::Standup, "Close draft")
                .key("mod+shift+x")
                .aliases(&["standup"]),
            Self::LeftSidebar => CommandMeta::new(Group::App, "Navigation")
                .key("mod+b")
                .aliases(&["left sidebar", "navigator", "panel"]),
            Self::RightSidebar => CommandMeta::new(Group::App, "Right sidebar")
                .key("mod+alt+b")
                .aliases(&["rail", "activity", "details", "panel"]),
            Self::Settings => CommandMeta::new(Group::App, "Settings")
                .key("mod+,")
                .aliases(&["preferences", "options", "config"]),
            Self::Keybindings => CommandMeta::new(Group::App, "Keybindings")
                .key("?")
                .aliases(&["shortcuts", "hotkeys", "keyboard", "help"]),
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        self.meta().label
    }

    /// Other names the user may know the action by, which the keybindings
    /// search also finds it by
    pub(super) const fn aliases(self) -> &'static [&'static str] {
        self.meta().aliases
    }

    /// The key it starts with
    pub(super) const fn default_key(self) -> Option<&'static str> {
        self.meta().key
    }

    #[must_use]
    pub fn default_chord(self) -> Option<Chord> {
        self.default_key().and_then(Chord::parse)
    }

    /// Holding the key down keeps running it
    #[must_use]
    pub const fn repeats(self) -> bool {
        self.meta().repeats
    }
}
