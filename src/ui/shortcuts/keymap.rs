//! The actions that keys can run, and which key runs each one. The user's
//! own keys sit over the defaults, so a default that changes later reaches
//! everyone who kept it.

pub use crate::ui::shortcuts::command::{Command, Group};
use serde::Serialize;
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    fmt,
};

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
        let mut keys = Vec::with_capacity(5);
        for (modifier, name) in platform_modifiers(mac) {
            if self.has(modifier) {
                keys.push(name.to_owned());
            }
        }
        keys.push(self.key_name(mac).into_owned());
        keys
    }

    fn key_name(&self, mac: bool) -> Cow<'static, str> {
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
            other => return Cow::Owned(other.to_uppercase()),
        };
        Cow::Borrowed(name)
    }

    /// In one piece for text, such as `⇧U` or `Shift+U`
    #[must_use]
    pub fn label(&self, mac: bool) -> String {
        let mut out = String::with_capacity(self.0.len().saturating_add(4));
        for (modifier, name) in platform_modifiers(mac) {
            if self.has(modifier) {
                if !mac && !out.is_empty() {
                    out.push('+');
                }
                out.push_str(name);
            }
        }
        if !mac && !out.is_empty() {
            out.push('+');
        }
        out.push_str(&self.key_name(mac));
        out
    }

    /// For `aria-keyshortcuts`
    #[must_use]
    pub fn aria(&self, mac: bool) -> String {
        let key: Cow<'static, str> = match self.key() {
            "arrowup" => Cow::Borrowed("ArrowUp"),
            "arrowdown" => Cow::Borrowed("ArrowDown"),
            "arrowleft" => Cow::Borrowed("ArrowLeft"),
            "arrowright" => Cow::Borrowed("ArrowRight"),
            "pageup" => Cow::Borrowed("PageUp"),
            "pagedown" => Cow::Borrowed("PageDown"),
            "plus" => Cow::Borrowed("Plus"),
            "enter" => Cow::Borrowed("Enter"),
            "backspace" => Cow::Borrowed("Backspace"),
            _ => self.key_name(mac),
        };
        let mut out = String::with_capacity(self.0.len().saturating_add(8));
        for modifier in MODIFIERS {
            if self.has(modifier) {
                if !out.is_empty() {
                    out.push('+');
                }
                out.push_str(match modifier {
                    "mod" if mac => "Meta",
                    "alt" => "Alt",
                    "shift" => "Shift",
                    _ => "Control",
                });
            }
        }
        if !out.is_empty() {
            out.push('+');
        }
        out.push_str(&key);
        out
    }
}

const fn platform_modifiers(mac: bool) -> [(&'static str, &'static str); 4] {
    if mac {
        [("ctrl", "⌃"), ("alt", "⌥"), ("shift", "⇧"), ("mod", "⌘")]
    } else {
        [
            ("mod", "Ctrl"),
            ("ctrl", "Ctrl"),
            ("alt", "Alt"),
            ("shift", "Shift"),
        ]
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
    #[cfg(test)]
    #[must_use]
    pub fn matches(&self, command: Command, query: &str, mac: bool) -> bool {
        let query = query.trim();
        if query.is_empty() {
            return true;
        }
        self.matches_normalized(command, &query.to_lowercase(), mac)
    }

    /// Whether `command` matches `query` (already trimmed and lowercased),
    /// checking its name, aliases, and assigned key.
    #[must_use]
    pub fn matches_normalized(&self, command: Command, query: &str, mac: bool) -> bool {
        if query.is_empty() {
            return true;
        }
        let is_key = self
            .chord(command)
            .is_some_and(|chord| chord.0 == query || chord.label(mac).to_lowercase() == query);
        if is_key {
            return true;
        }
        if !query.is_ascii() {
            return false;
        }
        let needle = query.as_bytes();
        std::iter::once(command.label())
            .chain(command.aliases().iter().copied())
            .any(|name| {
                name.as_bytes()
                    .windows(needle.len())
                    .any(|window| window.eq_ignore_ascii_case(needle))
            })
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
