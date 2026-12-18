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
fn search_finds_actions_by_name_or_key(
    #[case] query: &str,
    #[case] command: Command,
    #[case] expected: bool,
) {
    assert_eq!(Keymap::default().matches(command, query, true), expected);
}
