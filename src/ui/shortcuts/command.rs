//! Actions that keyboard shortcuts can run and how they are grouped in
//! Settings.

use crate::ui::shortcuts::keymap::Chord;
use serde::{Deserialize, Serialize};

/// A heading in the keybindings section, and the actions under it
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Move,
    Item,
    GoTo,
    Standup,
    App,
}

impl Group {
    pub const ALL: [Self; 5] = [Self::Move, Self::Item, Self::GoTo, Self::Standup, Self::App];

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
        Command::ALL
            .into_iter()
            .filter(move |command| command.meta().group == self)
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

/// An action a key can run. The serialized names are stored, so they must
/// not change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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
    /// In the order the keybindings section lists them
    pub const ALL: [Self; 39] = [
        Self::NextItem,
        Self::PreviousItem,
        Self::ToggleItem,
        Self::NextTab,
        Self::PreviousTab,
        Self::Start,
        Self::Settle,
        Self::Snooze,
        Self::Wait,
        Self::Reopen,
        Self::Pin,
        Self::ToggleRead,
        Self::TabDone,
        Self::OpenInBrowser,
        Self::AddNote,
        Self::Attention,
        Self::MyWork,
        Self::Todo,
        Self::Unread,
        Self::Reviews,
        Self::MyPrs,
        Self::Waiting,
        Self::Snoozed,
        Self::Settled,
        Self::Search,
        Self::NewNote,
        Self::UnreadOnly,
        Self::MarkAllRead,
        Self::Undo,
        Self::Refresh,
        Self::DraftStandup,
        Self::SaveStandup,
        Self::CopyStandup,
        Self::RedraftStandup,
        Self::CloseStandup,
        Self::LeftSidebar,
        Self::RightSidebar,
        Self::Settings,
        Self::Keybindings,
    ];

    /// Position in [`Self::ALL`], for indexed lookup tables.
    #[must_use]
    pub(super) const fn index(self) -> usize {
        match self {
            Self::NextItem => 0,
            Self::PreviousItem => 1,
            Self::ToggleItem => 2,
            Self::NextTab => 3,
            Self::PreviousTab => 4,
            Self::Start => 5,
            Self::Settle => 6,
            Self::Snooze => 7,
            Self::Wait => 8,
            Self::Reopen => 9,
            Self::Pin => 10,
            Self::ToggleRead => 11,
            Self::TabDone => 12,
            Self::OpenInBrowser => 13,
            Self::AddNote => 14,
            Self::Attention => 15,
            Self::MyWork => 16,
            Self::Todo => 17,
            Self::Unread => 18,
            Self::Reviews => 19,
            Self::MyPrs => 20,
            Self::Waiting => 21,
            Self::Snoozed => 22,
            Self::Settled => 23,
            Self::Search => 24,
            Self::NewNote => 25,
            Self::UnreadOnly => 26,
            Self::MarkAllRead => 27,
            Self::Undo => 28,
            Self::Refresh => 29,
            Self::DraftStandup => 30,
            Self::SaveStandup => 31,
            Self::CopyStandup => 32,
            Self::RedraftStandup => 33,
            Self::CloseStandup => 34,
            Self::LeftSidebar => 35,
            Self::RightSidebar => 36,
            Self::Settings => 37,
            Self::Keybindings => 38,
        }
    }

    /// A standup draft runs Claude or Codex, so it waits for the user to choose
    /// a key. The keys for an open draft hold the main modifier, as they have to
    /// work while the user types in it.
    #[allow(clippy::too_many_lines, reason = "one arm per command, so it grows with them")]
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
            Self::NextTab => CommandMeta::new(Group::Move, "Next tab").key("]").repeats(),
            Self::PreviousTab => CommandMeta::new(Group::Move, "Previous tab")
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
            Self::TabDone => CommandMeta::new(Group::Item, "Mark tab done").key("d"),
            Self::OpenInBrowser => CommandMeta::new(Group::Item, "Open in browser")
                .key("g")
                .aliases(&["link", "url", "web"]),
            Self::AddNote => CommandMeta::new(Group::Item, "Add a note")
                .key("c")
                .aliases(&["comment"]),
            Self::Attention => CommandMeta::new(Group::GoTo, "Needs attention")
                .key("0")
                .aliases(&["inbox", "home"]),
            Self::MyWork => CommandMeta::new(Group::GoTo, "My work").key("1"),
            Self::Todo => CommandMeta::new(Group::GoTo, "Todo").key("2"),
            Self::Unread => CommandMeta::new(Group::GoTo, "Unread").key("3"),
            Self::Reviews => CommandMeta::new(Group::GoTo, "PR reviews")
                .key("4")
                .aliases(&["pull requests", "github"]),
            Self::MyPrs => CommandMeta::new(Group::GoTo, "My PRs")
                .key("5")
                .aliases(&["pull requests", "github"]),
            Self::Waiting => CommandMeta::new(Group::GoTo, "Waiting").key("6"),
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
