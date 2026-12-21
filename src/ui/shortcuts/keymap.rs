//! The actions that keys can run, and which key runs each one. The user's
//! own keys sit over the defaults, so a default that changes later reaches
//! everyone who kept it.

use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fmt,
};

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
    const fn aliases(self) -> &'static [&'static str] {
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
    const fn default_key(self) -> Option<&'static str> {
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

/// Modifiers in the order a chord spells them. `mod` is ⌘ on macOS and Ctrl
/// elsewhere; `ctrl` is the Control key on macOS only.
const MODIFIERS: [&str; 4] = ["mod", "ctrl", "alt", "shift"];

/// Chords that the system menu or text editing uses
const RESERVED: [&str; 15] = [
    "mod+a",
    "mod+c",
    "mod+v",
    "mod+shift+v",
    "mod+x",
    "mod+z",
    "mod+shift+z",
    "mod+y",
    "mod+q",
    "mod+w",
    "mod+h",
    "mod+alt+h",
    "mod+m",
    "mod+r",
    "mod+ctrl+f",
];

/// A key with its modifiers, such as `mod+shift+u`, as `shortcuts.js` spells
/// key presses
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct Chord(String);

impl Chord {
    /// Reads a chord spelled the one way `shortcuts.js` spells it.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (ordered, key) = match text.rsplit_once('+') {
            Some((modifiers, key)) => {
                let mut order = MODIFIERS.iter();
                let ordered = modifiers
                    .split('+')
                    .all(|part| order.any(|modifier| *modifier == part));
                (ordered, key)
            }
            None => (true, text),
        };
        let key_fits = !key.is_empty()
            && !MODIFIERS.contains(&key)
            && !key.chars().any(|c| c.is_whitespace() || c.is_uppercase());
        (ordered && key_fits).then(|| Self(text.to_owned()))
    }

    fn key(&self) -> &str {
        self.0.rsplit('+').next().unwrap_or_default()
    }

    fn has(&self, modifier: &str) -> bool {
        self.0
            .rsplit_once('+')
            .is_some_and(|(held, _)| held.split('+').any(|part| part == modifier))
    }

    /// The system, text editing, or moving focus needs this chord, so no
    /// action can take it.
    #[must_use]
    pub fn is_reserved(&self) -> bool {
        // Fields, menus, and tabs use these with modifiers too, such as ⌘←.
        let edits_or_moves = matches!(
            self.key(),
            "tab"
                | "escape"
                | "enter"
                | "space"
                | "backspace"
                | "delete"
                | "insert"
                | "home"
                | "end"
                | "pageup"
                | "pagedown"
                | "arrowup"
                | "arrowdown"
                | "arrowleft"
                | "arrowright"
        );
        edits_or_moves || RESERVED.contains(&self.0.as_str())
    }

    /// The keys to draw, modifiers first as the platform orders them
    #[must_use]
    pub fn keys(&self, mac: bool) -> Vec<String> {
        let names: [(&str, &str); 4] = if mac {
            [("ctrl", "⌃"), ("alt", "⌥"), ("shift", "⇧"), ("mod", "⌘")]
        } else {
            [
                ("mod", "Ctrl"),
                ("ctrl", "Ctrl"),
                ("alt", "Alt"),
                ("shift", "Shift"),
            ]
        };
        names
            .into_iter()
            .filter(|(modifier, _)| self.has(modifier))
            .map(|(_, name)| name.to_owned())
            .chain([self.key_name(mac)])
            .collect()
    }

    fn key_name(&self, mac: bool) -> String {
        let name = match self.key() {
            "plus" => "+",
            "space" => "Space",
            "enter" if mac => "↩",
            "enter" => "Enter",
            "backspace" if mac => "⌫",
            "backspace" => "Backspace",
            "delete" => "Delete",
            "insert" => "Insert",
            "home" => "Home",
            "end" => "End",
            "pageup" => "Page Up",
            "pagedown" => "Page Down",
            "arrowup" => "↑",
            "arrowdown" => "↓",
            "arrowleft" => "←",
            "arrowright" => "→",
            other => return other.to_uppercase(),
        };
        name.to_owned()
    }

    /// In one piece for text, such as `⇧U` or `Shift+U`
    #[must_use]
    pub fn label(&self, mac: bool) -> String {
        self.keys(mac).join(if mac { "" } else { "+" })
    }

    /// For `aria-keyshortcuts`
    #[must_use]
    pub fn aria(&self, mac: bool) -> String {
        let key = match self.key() {
            "arrowup" => "ArrowUp".to_owned(),
            "arrowdown" => "ArrowDown".to_owned(),
            "arrowleft" => "ArrowLeft".to_owned(),
            "arrowright" => "ArrowRight".to_owned(),
            "pageup" => "PageUp".to_owned(),
            "pagedown" => "PageDown".to_owned(),
            "plus" => "Plus".to_owned(),
            "enter" => "Enter".to_owned(),
            "backspace" => "Backspace".to_owned(),
            _ => self.key_name(mac),
        };
        MODIFIERS
            .into_iter()
            .filter(|modifier| self.has(modifier))
            .map(|modifier| match modifier {
                "mod" if mac => "Meta",
                "alt" => "Alt",
                "shift" => "Shift",
                _ => "Control",
            })
            .chain([key.as_str()])
            .collect::<Vec<_>>()
            .join("+")
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Which key runs each action. No two actions share a key: a key the user set
/// hides a default on the same key, as when a later version adds one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Keymap {
    /// The keys the user changed, with `None` for an action left without one
    custom: BTreeMap<Command, Option<Chord>>,
}

impl Keymap {
    /// Reads stored keys, dropping actions this version does not have, keys
    /// no action may take, and all but the first of two on one key.
    #[must_use]
    pub fn from_stored(stored: &HashMap<String, Option<String>>) -> Self {
        let mut keymap = Self::default();
        for command in Command::ALL {
            let name = serde_json::to_value(command).ok();
            let Some(key) = name
                .as_ref()
                .and_then(|name| name.as_str())
                .and_then(|name| stored.get(name))
            else {
                continue;
            };
            let chord = match key.as_deref().map(Chord::parse) {
                None => None,
                Some(Some(chord)) if !chord.is_reserved() => Some(chord),
                Some(_) => continue,
            };
            if chord.is_none() || !keymap.custom.values().any(|taken| *taken == chord) {
                keymap.custom.insert(command, chord);
            }
        }
        keymap
    }

    /// The key that runs `command`, borrowed without allocating
    fn chord_str(&self, command: Command) -> Option<&str> {
        self.custom.get(&command).map_or_else(
            || {
                command.default_key().filter(|default| {
                    !self
                        .custom
                        .values()
                        .any(|taken| taken.as_ref().is_some_and(|taken| taken.0 == *default))
                })
            },
            |custom| custom.as_ref().map(|chord| chord.0.as_str()),
        )
    }

    /// The key that runs `command`
    #[must_use]
    pub fn chord(&self, command: Command) -> Option<Chord> {
        self.chord_str(command).map(|key| Chord(key.to_owned()))
    }

    /// The user changed the key of `command`
    #[must_use]
    pub fn is_custom(&self, command: Command) -> bool {
        self.custom.contains_key(&command)
    }

    #[must_use]
    pub fn is_changed(&self) -> bool {
        !self.custom.is_empty()
    }

    /// The action other than `command` that `chord` runs
    #[must_use]
    pub fn owner(&self, chord: &Chord, command: Command) -> Option<Command> {
        Command::ALL
            .into_iter()
            .find(|other| *other != command && self.chord_str(*other) == Some(chord.0.as_str()))
    }

    /// Gives `chord` to `command`, taking it from the action that had it.
    pub fn assign(&mut self, command: Command, chord: Chord) {
        if let Some(owner) = self.owner(&chord, command) {
            self.unassign(owner);
        }
        if command.default_key() == Some(chord.0.as_str()) {
            self.custom.remove(&command);
        } else {
            self.custom.insert(command, Some(chord));
        }
    }

    /// Leaves `command` without a key.
    pub fn unassign(&mut self, command: Command) {
        if command.default_key().is_none() {
            self.custom.remove(&command);
        } else {
            self.custom.insert(command, None);
        }
    }

    /// Every key in use, with the action it runs
    pub fn bound(&self) -> impl Iterator<Item = (Chord, Command)> {
        Command::ALL
            .into_iter()
            .filter_map(|command| Some((self.chord(command)?, command)))
    }

    /// Whether the keybindings search `query` finds `command`, by its name,
    /// one of its other names, or its key
    #[must_use]
    pub fn matches(&self, command: Command, query: &str, mac: bool) -> bool {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        let chord = self.chord(command);
        let is_key = chord
            .as_ref()
            .is_some_and(|chord| chord.label(mac).to_lowercase() == query || chord.0 == query);
        is_key
            || std::iter::once(command.label())
                .chain(command.aliases().iter().copied())
                .any(|name| name.to_lowercase().contains(&query))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_none, assert_some, assert_some_eq};
    use rstest::rstest;
    use std::collections::HashSet;

    fn chord(text: &str) -> Chord {
        assert_some!(Chord::parse(text))
    }

    #[test]
    fn default_keys_are_valid_free_and_distinct() {
        let mut seen = HashSet::new();
        for command in Command::ALL {
            let Some(key) = command.default_key() else {
                continue;
            };
            let chord = chord(key);
            assert!(!chord.is_reserved(), "{command:?} on {key}");
            assert!(seen.insert(chord), "{key} is used twice");
        }
    }

    #[rstest]
    #[case::empty("")]
    #[case::only_a_modifier("mod")]
    #[case::no_key("mod+")]
    #[case::wrong_order("shift+mod+u")]
    #[case::repeated_modifier("mod+mod+u")]
    #[case::unknown_modifier("hyper+u")]
    #[case::uppercase("mod+U")]
    fn misspelled_chords_do_not_parse(#[case] text: &str) {
        assert_none!(Chord::parse(text));
    }

    #[rstest]
    #[case::copy("mod+c", true)]
    #[case::quit("mod+q", true)]
    #[case::tab_with_modifiers("mod+shift+tab", true)]
    #[case::enter("enter", true)]
    #[case::moves_a_tab("alt+arrowup", true)]
    #[case::moves_a_word("mod+arrowleft", true)]
    #[case::deletes_a_word("mod+backspace", true)]
    #[case::copies_on_linux("mod+insert", true)]
    #[case::enter_with_mod("mod+enter", true)]
    #[case::letter("c", false)]
    #[case::function_key("f5", false)]
    fn keys_the_system_or_focus_needs_are_reserved(#[case] text: &str, #[case] expected: bool) {
        assert_eq!(chord(text).is_reserved(), expected);
    }

    #[rstest]
    #[case::letter("shift+u", "⇧U", "Shift+U", "Shift+U")]
    #[case::all_modifiers(
        "mod+ctrl+alt+shift+k",
        "⌃⌥⇧⌘K",
        "Ctrl+Ctrl+Alt+Shift+K",
        "Meta+Control+Alt+Shift+K"
    )]
    #[case::named("mod+arrowup", "⌘↑", "Ctrl+↑", "Meta+ArrowUp")]
    #[case::plus("mod+plus", "⌘+", "Ctrl++", "Meta+Plus")]
    fn chords_read_as_each_platform_writes_them(
        #[case] text: &str,
        #[case] mac: &str,
        #[case] other: &str,
        #[case] aria: &str,
    ) {
        let chord = chord(text);
        assert_eq!(chord.label(true), mac);
        assert_eq!(chord.label(false), other);
        assert_eq!(chord.aria(true), aria);
    }

    #[test]
    fn taking_a_key_leaves_its_old_action_without_one() {
        let mut keymap = Keymap::default();
        assert_some_eq!(keymap.owner(&chord("s"), Command::Pin), Command::Snooze);

        keymap.assign(Command::Pin, chord("s"));

        assert_some_eq!(keymap.chord(Command::Pin), chord("s"));
        assert_none!(keymap.chord(Command::Snooze));
        assert_none!(keymap.owner(&chord("p"), Command::Snooze));
        assert_eq!(
            keymap
                .bound()
                .filter(|(bound, _)| *bound == chord("s"))
                .count(),
            1
        );
    }

    #[test]
    fn assigning_the_default_key_drops_the_change() {
        let mut keymap = Keymap::default();
        keymap.assign(Command::Settle, chord("x"));
        assert!(keymap.is_custom(Command::Settle));

        keymap.assign(Command::Settle, chord("e"));

        assert_eq!(keymap, Keymap::default());
    }

    #[test]
    fn stored_keys_survive_a_round_trip() {
        let mut keymap = Keymap::default();
        keymap.assign(Command::Settle, chord("mod+e"));
        keymap.unassign(Command::Snooze);
        keymap.assign(Command::DraftStandup, chord("shift+d"));

        let json = claims::assert_ok!(serde_json::to_string(&keymap));
        let stored = claims::assert_ok!(serde_json::from_str(&json));

        assert_eq!(Keymap::from_stored(&stored), keymap);
    }

    #[test]
    fn stored_keys_that_no_longer_fit_are_dropped() {
        let stored = [
            ("settle", Some("x")),
            ("snooze", Some("x")),
            ("pin", Some("mod+q")),
            ("wait", Some("not a key")),
            ("retired-action", Some("y")),
            ("start", None),
        ]
        .map(|(name, key)| (name.to_owned(), key.map(ToOwned::to_owned)));

        let keymap = Keymap::from_stored(&HashMap::from(stored));

        assert_some_eq!(keymap.chord(Command::Settle), chord("x"));
        assert_some_eq!(keymap.chord(Command::Snooze), chord("s"));
        assert_some_eq!(keymap.chord(Command::Pin), chord("p"));
        assert_some_eq!(keymap.chord(Command::Wait), chord("w"));
        assert_none!(keymap.chord(Command::Start));
    }

    #[rstest]
    #[case::name("settle", Command::Settle, true)]
    #[case::key("⇧u", Command::MarkAllRead, true)]
    #[case::key_of_another("x", Command::Pin, false)]
    #[case::blank("  ", Command::Pin, true)]
    #[case::other_name("left sidebar", Command::LeftSidebar, true)]
    #[case::part_of_other_name("bar", Command::LeftSidebar, true)]
    #[case::other_name_in_any_case("Shortcuts", Command::Keybindings, true)]
    #[case::other_name_of_another("navigator", Command::RightSidebar, false)]
    fn search_finds_actions_by_name_other_name_or_key(
        #[case] query: &str,
        #[case] command: Command,
        #[case] expected: bool,
    ) {
        assert_eq!(Keymap::default().matches(command, query, true), expected);
    }
}
