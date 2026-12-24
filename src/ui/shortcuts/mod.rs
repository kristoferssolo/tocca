//! Keyboard shortcuts: [`keymap`] says which key runs which action,
//! `shortcuts.js` turns key presses into actions, [`run`] performs them, and
//! [`editor`] is the keybindings section of Settings. The section follows
//! t3code's: a keycap per key, recording in place, and Reset and Unassign on
//! hover.

mod command;
pub mod editor;
pub mod keymap;
pub mod run;

use crate::{
    domain::ThreadId,
    ui::{
        AppState, KEYMAP_KEY,
        outline::row_id,
        save_storage, send_eval,
        shortcuts::{
            keymap::{Chord, Command, Keymap},
            run::{Focused, Place},
        },
    },
};
use dioxus::prelude::*;
use serde::Deserialize;

const LISTEN_SCRIPT: &str = concat!(include_str!("shortcuts.js"), "\nawait listen(dioxus);");

/// Focuses the element whose id it receives once it renders, scrolling only
/// as far as it needs. With an item as well, it leaves the focus alone once
/// the user has moved it elsewhere from that item.
const FOCUS_SCRIPT: &str = "const [id, from] = await dioxus.recv(); \
    const moved = () => { const active = document.activeElement; \
    return from !== null && active !== null && active !== document.body && active.closest('[data-item]')?.dataset.item !== from; }; \
    const focus = (tries) => { if (moved()) return; const element = document.getElementById(id); \
    if (element) { element.focus({ preventScroll: true, focusVisible: true }); element.scrollIntoView({ block: 'nearest' }); } \
    else if (tries > 0) requestAnimationFrame(() => focus(tries - 1)); }; \
    requestAnimationFrame(() => focus(10)); return true;";

/// Focuses the element with id `id` once it renders, even if the caller
/// disappears in that render.
pub fn focus(id: String) {
    send_eval(FOCUS_SCRIPT, (id, None::<ThreadId>));
}

/// Moves the focus on from item `from`, which a key made leave, to `next`.
pub fn focus_successor(from: ThreadId, next: &ThreadId) {
    send_eval(FOCUS_SCRIPT, (row_id(next), Some(from)));
}

/// What `shortcuts.js` sends
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum KeyEvent {
    Ready {
        mac: bool,
    },
    Run {
        command: Command,
        item: Option<ThreadId>,
        request: Option<String>,
        place: Place,
        wide: bool,
    },
    Recorded {
        chord: String,
    },
}

/// What the keybindings section is changing
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Editing {
    #[default]
    Idle,
    /// The next key press becomes the key of `command`. `reserved` is the
    /// last one pressed that no action may take.
    Recording {
        command: Command,
        reserved: Option<Chord>,
    },
    /// `owner` has the `chord` the user chose for `command`, so it asks first.
    Clash {
        command: Command,
        chord: Chord,
        owner: Command,
    },
}

/// Preformatted `(label, aria)` strings for [`Command::ALL`], recomputed only
/// when the keymap or platform changes.
type FormattedBindings = Vec<(Option<String>, Option<String>)>;

/// The keyboard shortcuts' state
#[derive(Clone, Copy)]
pub struct ShortcutsState {
    /// The user's keys last across restarts.
    keymap: Signal<Keymap>,
    editing: Signal<Editing>,
    /// ⌘ is the main modifier; a web client learns this from the page
    mac: Signal<bool>,
    formatted: Memo<FormattedBindings>,
    /// The item a key is acting on, and the one to focus if it leaves
    successor: Signal<Option<(ThreadId, ThreadId)>>,
}

pub fn use_shortcuts_state() -> ShortcutsState {
    let keymap = use_signal(Keymap::default);
    let mac = use_signal(|| cfg!(target_os = "macos"));
    let formatted = use_memo(move || {
        let keymap = keymap.read();
        let mac = mac();
        Command::ALL
            .into_iter()
            .map(|command| {
                keymap
                    .chord(command)
                    .map_or((None, None), |chord| (Some(chord.label(mac)), Some(chord.aria(mac))))
            })
            .collect()
    });
    ShortcutsState {
        keymap,
        editing: use_signal(Editing::default),
        mac,
        formatted,
        successor: use_signal(|| None),
    }
}

impl ShortcutsState {
    pub fn load(mut self, keymap: Keymap) {
        self.keymap.set(keymap);
    }

    /// `label` for a tooltip, with the key of `command` when it has one
    pub fn tip(self, label: &str, command: Command) -> String {
        self.formatted
            .read()
            .get(command.index())
            .and_then(|(key, _)| key.as_deref())
            .map_or_else(|| label.to_owned(), |key| format!("{label} ({key})"))
    }

    /// The key of `command` as a menu row shows it
    pub fn key(self, command: Command) -> Option<String> {
        self.formatted
            .read()
            .get(command.index())
            .and_then(|(key, _)| key.clone())
    }

    /// The key of `command` for `aria-keyshortcuts`
    pub fn aria(self, command: Command) -> Option<String> {
        self.formatted
            .read()
            .get(command.index())
            .and_then(|(_, aria)| aria.clone())
    }

    /// Hands a request for item `id` the item to focus once it goes through,
    /// if a key asked for it. Later requests get nothing, even if this fails.
    pub fn take_successor(mut self, id: &ThreadId) -> Option<ThreadId> {
        self.successor
            .take()
            .filter(|(from, _)| from == id)
            .map(|(_, next)| next)
    }

    /// Drops the item to focus when the user cancels what a key asked for.
    pub fn forget_successor(mut self) {
        self.successor.set(None);
    }

    fn change(mut self, change: impl FnOnce(&mut Keymap)) {
        change(&mut self.keymap.write());
        save_storage(KEYMAP_KEY, self.keymap.peek().clone());
    }

    fn record(mut self, command: Command) {
        self.editing.set(Editing::Recording {
            command,
            reserved: None,
        });
        focus(editor::recorder_id(command));
    }

    /// Ends editing and returns focus to the key of `command`.
    fn finish(mut self, command: Command) {
        self.editing.set(Editing::Idle);
        focus(editor::key_id(command));
    }

    /// Keeps the key `command` has when the focus leaves its recorder.
    fn stop_recording(mut self, command: Command) {
        let recording = matches!(
            *self.editing.peek(),
            Editing::Recording { command: at, .. } if at == command
        );
        if recording {
            self.editing.set(Editing::Idle);
        }
    }

    /// Takes the key press `chord` for the action being recorded. Escape
    /// keeps the key it has and Backspace leaves it without one.
    fn recorded(mut self, chord: &str) {
        let Editing::Recording { command, .. } = *self.editing.peek() else {
            return;
        };
        match chord {
            "escape" => self.finish(command),
            "backspace" => {
                self.change(|keymap| keymap.unassign(command));
                self.finish(command);
            }
            _ => match Chord::parse(chord) {
                Some(chord) if chord.is_reserved() => self.editing.set(Editing::Recording {
                    command,
                    reserved: Some(chord),
                }),
                Some(chord) => self.choose(command, chord),
                None => {}
            },
        }
    }

    /// Gives `chord` to `command`, asking first when another action has it.
    fn choose(mut self, command: Command, chord: Chord) {
        let owner = self.keymap.peek().owner(&chord, command);
        if let Some(owner) = owner {
            self.editing.set(Editing::Clash {
                command,
                chord,
                owner,
            });
            focus(editor::replace_id(command));
            return;
        }
        self.change(|keymap| keymap.assign(command, chord));
        self.finish(command);
    }

    /// Takes the key from the action that had it.
    fn replace(self) {
        let editing = self.editing.peek().clone();
        if let Editing::Clash { command, chord, .. } = editing {
            self.change(|keymap| keymap.assign(command, chord));
            self.finish(command);
        }
    }

    /// Gives `command` its default key back, asking first when another
    /// action has it now.
    fn reset(self, command: Command) {
        if let Some(chord) = command.default_chord() {
            self.choose(command, chord);
        } else {
            self.change(|keymap| keymap.unassign(command));
            self.finish(command);
        }
    }
}

/// Listens for key presses while the app runs, and keeps the page told which
/// keys do something.
pub fn use_shortcuts() {
    let app = use_context::<AppState>();
    let shortcuts = app.shortcuts;
    let mut listener = use_signal(|| None::<document::Eval>);
    use_future(move || async move {
        let mut eval = document::eval(LISTEN_SCRIPT);
        listener.set(Some(eval));
        while let Ok(event) = eval.recv::<KeyEvent>().await {
            match event {
                KeyEvent::Ready { mac } => {
                    let mut known = shortcuts.mac;
                    known.set(mac);
                }
                KeyEvent::Run {
                    command,
                    item,
                    request,
                    place,
                    wide,
                } => {
                    let on = Focused {
                        item,
                        request,
                        place,
                        wide,
                    };
                    app.run(command, &on);
                }
                KeyEvent::Recorded { chord } => shortcuts.recorded(&chord),
            }
        }
    });
    use_effect(move || {
        let Some(listener) = listener() else {
            return;
        };
        let bindings = shortcuts
            .keymap
            .read()
            .bound()
            .map(|(chord, command)| {
                let binding =
                    serde_json::json!({ "command": command, "repeats": command.repeats() });
                (chord.to_string(), binding)
            })
            .collect::<serde_json::Map<_, _>>();
        let recording = matches!(&*shortcuts.editing.read(), Editing::Recording { .. });
        let _ = listener.send(serde_json::json!({ "bindings": bindings, "recording": recording }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::Inbox,
        bench,
        domain::ThreadState,
        ui::{
            navigator::Panels,
            use_app_state,
            view::{self, Section, Shelf},
        },
    };
    use claims::{assert_none, assert_some, assert_some_eq};
    use dioxus::core::NoOpMutations;
    use editor::Keybindings;
    use std::{cell::RefCell, collections::HashSet, rc::Rc};

    #[derive(Clone)]
    struct HarnessProps {
        handle: Rc<RefCell<Option<AppState>>>,
    }

    impl PartialEq for HarnessProps {
        fn eq(&self, other: &Self) -> bool {
            Rc::ptr_eq(&self.handle, &other.handle)
        }
    }

    #[allow(non_snake_case)]
    fn Harness(props: HarnessProps) -> Element {
        let HarnessProps { handle } = props;
        let state = use_app_state(Inbox {
            threads: bench::threads().into_iter().collect(),
            ..Inbox::default()
        });
        *handle.borrow_mut() = Some(state);
        rsx! {
            Keybindings {}
        }
    }

    struct Screen {
        vdom: VirtualDom,
        state: AppState,
    }

    impl Screen {
        fn new() -> Self {
            let handle = Rc::new(RefCell::new(None));
            let mut vdom = VirtualDom::new_with_props(
                Harness,
                HarnessProps {
                    handle: Rc::clone(&handle),
                },
            );
            vdom.rebuild_in_place();
            let state = handle.borrow().expect("state initialized");
            let mut screen = Self { vdom, state };
            screen.after(|mut state| {
                state.shortcuts.mac.set(true);
                state.shelves.set(Some(HashSet::new()));
                state.pins.set(Some(Vec::new()));
                state.panels.set(Some(Panels::default()));
                state.section.set(Section::Inbox);
            });
            screen
        }

        fn after(&mut self, change: impl FnOnce(AppState)) -> String {
            let state = self.state;
            self.vdom.in_runtime(|| change(state));
            self.vdom.render_immediate(&mut NoOpMutations);
            dioxus::ssr::render(&self.vdom)
        }

        fn press(&mut self, command: Command, on: &Focused) {
            self.after(|state| state.run(command, on));
        }

        fn chord(&self, command: Command) -> Option<String> {
            self.state
                .shortcuts
                .keymap
                .peek()
                .chord(command)
                .map(|chord| chord.to_string())
        }
    }

    #[test]
    fn recording_a_free_key_assigns_it() {
        let mut screen = Screen::new();
        let html = screen.after(|state| state.shortcuts.record(Command::Settle));
        assert!(html.contains("Press shortcut"), "{html}");

        let html = screen.after(|state| state.shortcuts.recorded("x"));

        assert_some_eq!(screen.chord(Command::Settle), "x");
        assert!(!html.contains("Press shortcut"), "{html}");
        assert!(html.contains("Change key for Settle: X"), "{html}");
        assert!(html.contains(">Custom<"), "{html}");
        assert!(html.contains(">Reset all<"), "{html}");
    }

    #[test]
    fn a_taken_key_asks_before_it_moves() {
        let mut screen = Screen::new();
        let html = screen.after(|state| {
            state.shortcuts.record(Command::Pin);
            state.shortcuts.recorded("s");
        });
        assert!(html.contains("Used by Snooze"), "{html}");
        assert_some_eq!(screen.chord(Command::Pin), "p");

        screen.after(|state| state.shortcuts.finish(Command::Pin));
        assert_some_eq!(screen.chord(Command::Snooze), "s");

        screen.after(|state| {
            state.shortcuts.record(Command::Pin);
            state.shortcuts.recorded("s");
            state.shortcuts.replace();
        });
        assert_some_eq!(screen.chord(Command::Pin), "s");
        assert_none!(screen.chord(Command::Snooze));

        let html = screen.after(|state| state.shortcuts.reset(Command::Snooze));
        assert!(html.contains("Used by Pin or unpin"), "{html}");
    }

    #[test]
    fn a_reserved_key_keeps_recording_and_escape_keeps_the_old_key() {
        let mut screen = Screen::new();
        let html = screen.after(|state| {
            state.shortcuts.record(Command::Settle);
            state.shortcuts.recorded("mod+q");
        });
        assert!(html.contains("⌘Q is reserved"), "{html}");
        assert!(html.contains("Press shortcut"), "{html}");

        let html = screen.after(|state| state.shortcuts.recorded("escape"));
        assert!(!html.contains("Press shortcut"), "{html}");
        assert_some_eq!(screen.chord(Command::Settle), "e");

        screen.after(|state| {
            state.shortcuts.record(Command::Settle);
            state.shortcuts.recorded("backspace");
        });
        assert_none!(screen.chord(Command::Settle));
    }

    #[test]
    fn leaving_one_recorder_for_another_keeps_the_new_one() {
        let mut screen = Screen::new();
        screen.after(|state| {
            state.shortcuts.record(Command::Settle);
            state.shortcuts.record(Command::Snooze);
            state.shortcuts.stop_recording(Command::Settle);
            state.shortcuts.recorded("x");
        });
        assert_some_eq!(screen.chord(Command::Snooze), "x");
        assert_some_eq!(screen.chord(Command::Settle), "e");
    }

    #[test]
    fn item_keys_act_on_the_focused_item_before_the_active_one() {
        let mut screen = Screen::new();
        let active = assert_some!(screen.vdom.in_runtime(|| screen.state.active()));
        let other = screen
            .state
            .outline_threads
            .peek()
            .iter()
            .map(|thread| thread.id.clone())
            .find(|id| *id != active);
        let other = assert_some!(other);
        let on_other = Focused {
            item: Some(other.clone()),
            ..Focused::default()
        };

        screen.press(Command::Pin, &on_other);
        screen.press(Command::Pin, &Focused::default());

        assert_some_eq!(&*screen.state.pins.peek(), &vec![other, active]);
    }

    #[test]
    fn only_the_request_a_key_made_moves_the_focus_on() {
        let mut screen = Screen::new();
        let first = assert_some!(
            screen
                .state
                .outline_threads
                .peek()
                .first()
                .map(|thread| thread.id.clone())
        );
        let on = Focused {
            item: Some(first),
            place: Place::Row,
            ..Focused::default()
        };

        screen.press(Command::Snooze, &on);
        assert_some!(screen.state.shortcuts.successor.peek().as_ref());
        screen.after(AppState::close_snooze_menu);
        assert_none!(screen.state.shortcuts.successor.peek().as_ref());

        screen.press(Command::Reopen, &on);
        assert_none!(
            screen.state.shortcuts.successor.peek().as_ref(),
            "the item is already in the inbox"
        );

        // Rendering would send the request to the real backend.
        let state = screen.state;
        screen.vdom.in_runtime(|| state.run(Command::Settle, &on));
        assert_none!(state.shortcuts.successor.peek().as_ref());
    }

    #[test]
    fn keys_do_nothing_under_settings_or_a_menu() {
        let mut screen = Screen::new();
        screen.after(|mut state| state.snooze_menu.set(Some("open".to_owned())));
        screen.press(Command::Todo, &Focused::default());
        screen.press(Command::Keybindings, &Focused::default());
        assert_eq!(*screen.state.section.peek(), Section::Inbox);
        assert!(!*screen.state.settings.open.peek());

        screen.after(|mut state| {
            state.snooze_menu.set(None);
            state.settings.open.set(true);
        });
        screen.press(Command::Todo, &Focused::default());
        assert_eq!(*screen.state.section.peek(), Section::Inbox);

        screen.after(|mut state| state.settings.open.set(false));
        screen.press(Command::Todo, &Focused::default());
        assert_eq!(*screen.state.section.peek(), Section::Todo);
    }

    #[test]
    fn tab_keys_go_around_the_open_item() {
        let mut screen = Screen::new();
        let thread = screen
            .state
            .threads
            .peek()
            .iter()
            .find(|thread| view::tabs(thread).len() > 1)
            .cloned();
        let thread = assert_some!(thread);
        let on = Focused {
            item: Some(thread.id.clone()),
            ..Focused::default()
        };
        screen.after(|state| {
            if state.expanded.peek().contains(&thread.id) {
                state.toggle(&thread.id);
            }
        });

        screen.press(Command::NextTab, &on);
        assert!(screen.state.expanded.peek().contains(&thread.id));
        assert_none!(screen.state.tabs.peek().get(&thread.id), "only opens it");

        let count = view::tabs(&thread).len();
        let mut seen = HashSet::new();
        for _ in 0..count {
            screen.press(Command::NextTab, &on);
            seen.insert(assert_some!(
                screen.state.tabs.peek().get(&thread.id).cloned()
            ));
        }
        assert_eq!(seen.len(), count);
    }

    #[test]
    fn shelved_items_take_only_the_actions_their_buttons_offer() {
        let mut screen = Screen::new();
        let settled = screen
            .state
            .threads
            .peek()
            .iter()
            .find(|thread| matches!(thread.state, ThreadState::Settled { .. }))
            .map(|thread| thread.id.clone());
        let on = Focused {
            item: settled,
            ..Focused::default()
        };
        screen.press(Command::Settled, &Focused::default());
        assert!(screen.state.shelf_open(Shelf::Settled));

        screen.press(Command::Snooze, &on);
        assert_none!(screen.state.snooze_menu.peek().as_ref());
    }
}
