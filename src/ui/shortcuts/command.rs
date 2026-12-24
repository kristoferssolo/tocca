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
            .filter(move |command| command.group() == self)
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

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NextItem => "Next item",
            Self::PreviousItem => "Previous item",
            Self::ToggleItem => "Open or close item",
            Self::NextTab => "Next tab",
            Self::PreviousTab => "Previous tab",
            Self::Start => "Start",
            Self::Settle => "Settle",
            Self::Snooze => "Snooze",
            Self::Wait => "Wait on someone else",
            Self::Reopen => "Back to inbox",
            Self::Pin => "Pin or unpin",
            Self::ToggleRead => "Mark read or unread",
            Self::TabDone => "Mark tab done",
            Self::OpenInBrowser => "Open in browser",
            Self::AddNote => "Add a note",
            Self::Attention => "Needs attention",
            Self::MyWork => "My work",
            Self::Todo => "Todo",
            Self::Unread => "Unread",
            Self::Reviews => "PR reviews",
            Self::MyPrs => "My PRs",
            Self::Waiting => "Waiting",
            Self::Snoozed => "Snoozed",
            Self::Settled => "Settled",
            Self::Search => "Search",
            Self::NewNote => "New note",
            Self::UnreadOnly => "Show only unread",
            Self::MarkAllRead => "Mark all read",
            Self::Undo => "Undo",
            Self::Refresh => "Refresh",
            Self::DraftStandup => "Draft standup",
            Self::SaveStandup => "Save draft",
            Self::CopyStandup => "Copy draft",
            Self::RedraftStandup => "Draft again",
            Self::CloseStandup => "Close draft",
            Self::LeftSidebar => "Navigation",
            Self::RightSidebar => "Right sidebar",
            Self::Settings => "Settings",
            Self::Keybindings => "Keybindings",
        }
    }

    /// Other names the user may know the action by, which the keybindings
    /// search also finds it by
    pub(super) const fn aliases(self) -> &'static [&'static str] {
        match self {
            Self::NextItem => &["down"],
            Self::PreviousItem => &["up"],
            Self::ToggleItem => &["expand", "collapse"],
            Self::Start => &["begin", "in progress"],
            Self::Settle => &["archive"],
            Self::Snooze => &["later", "remind"],
            Self::Wait => &["waiting", "blocked"],
            Self::Reopen => &["reopen", "unsettle", "unsnooze", "unwait"],
            Self::OpenInBrowser => &["link", "url", "web"],
            Self::AddNote => &["comment"],
            Self::Attention => &["inbox", "home"],
            Self::Reviews | Self::MyPrs => &["pull requests", "github"],
            Self::Search => &["find", "filter"],
            Self::UnreadOnly => &["filter"],
            Self::Refresh => &["sync", "reload", "fetch"],
            Self::DraftStandup
            | Self::SaveStandup
            | Self::CopyStandup
            | Self::RedraftStandup
            | Self::CloseStandup => &["standup"],
            Self::LeftSidebar => &["left sidebar", "navigator", "panel"],
            Self::RightSidebar => &["rail", "activity", "details", "panel"],
            Self::Settings => &["preferences", "options", "config"],
            Self::Keybindings => &["shortcuts", "hotkeys", "keyboard", "help"],
            Self::NextTab
            | Self::PreviousTab
            | Self::Pin
            | Self::ToggleRead
            | Self::TabDone
            | Self::MyWork
            | Self::Todo
            | Self::Unread
            | Self::Waiting
            | Self::Snoozed
            | Self::Settled
            | Self::NewNote
            | Self::MarkAllRead
            | Self::Undo => &[],
        }
    }

    const fn group(self) -> Group {
        match self {
            Self::NextItem
            | Self::PreviousItem
            | Self::ToggleItem
            | Self::NextTab
            | Self::PreviousTab => Group::Move,
            Self::Start
            | Self::Settle
            | Self::Snooze
            | Self::Wait
            | Self::Reopen
            | Self::Pin
            | Self::ToggleRead
            | Self::TabDone
            | Self::OpenInBrowser
            | Self::AddNote => Group::Item,
            Self::Attention
            | Self::MyWork
            | Self::Todo
            | Self::Unread
            | Self::Reviews
            | Self::MyPrs
            | Self::Waiting
            | Self::Snoozed
            | Self::Settled => Group::GoTo,
            Self::DraftStandup
            | Self::SaveStandup
            | Self::CopyStandup
            | Self::RedraftStandup
            | Self::CloseStandup => Group::Standup,
            Self::Search
            | Self::NewNote
            | Self::UnreadOnly
            | Self::MarkAllRead
            | Self::Undo
            | Self::Refresh
            | Self::LeftSidebar
            | Self::RightSidebar
            | Self::Settings
            | Self::Keybindings => Group::App,
        }
    }

    /// The key it starts with. A standup draft runs Claude or Codex, so it
    /// waits for the user to choose one. The keys for an open draft hold the
    /// main modifier, as they have to work while the user types in it.
    pub(super) const fn default_key(self) -> Option<&'static str> {
        Some(match self {
            Self::NextItem => "j",
            Self::PreviousItem => "k",
            Self::ToggleItem => "o",
            Self::NextTab => "]",
            Self::PreviousTab => "[",
            Self::Start => "t",
            Self::Settle => "e",
            Self::Snooze => "s",
            Self::Wait => "w",
            Self::Reopen => "r",
            Self::Pin => "p",
            Self::ToggleRead => "u",
            Self::TabDone => "d",
            Self::OpenInBrowser => "g",
            Self::AddNote => "c",
            Self::Attention => "0",
            Self::MyWork => "1",
            Self::Todo => "2",
            Self::Unread => "3",
            Self::Reviews => "4",
            Self::MyPrs => "5",
            Self::Waiting => "6",
            Self::Snoozed => "7",
            Self::Settled => "8",
            Self::Search => "/",
            Self::NewNote => "n",
            Self::UnreadOnly => "f",
            Self::MarkAllRead => "shift+u",
            Self::Undo => "z",
            Self::Refresh => "shift+r",
            Self::DraftStandup => return None,
            Self::SaveStandup => "mod+s",
            Self::CopyStandup => "mod+shift+c",
            Self::RedraftStandup => "mod+shift+d",
            Self::CloseStandup => "mod+shift+x",
            Self::LeftSidebar => "mod+b",
            Self::RightSidebar => "mod+alt+b",
            Self::Settings => "mod+,",
            Self::Keybindings => "?",
        })
    }

    #[must_use]
    pub fn default_chord(self) -> Option<Chord> {
        self.default_key().and_then(Chord::parse)
    }

    /// Holding the key down keeps running it
    #[must_use]
    pub const fn repeats(self) -> bool {
        matches!(
            self,
            Self::NextItem | Self::PreviousItem | Self::NextTab | Self::PreviousTab
        )
    }
}
