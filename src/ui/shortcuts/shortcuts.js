/*
 * Runs the app's keyboard shortcuts. Rust sends which chord runs which
 * action, and whether the keybindings section is recording a new one; this
 * sends back the action to run, or the chord pressed while recording.
 *
 * Chords match here because only the page can cancel a key's own effect
 * before it happens. `chordOf` spells every chord, recorded or matched, so
 * both always agree; `keymap.rs` reads the same spelling.
 *
 * Rust appends the call to `listen`, as this file is not a module.
 */
const PHYSICAL_KEYS = {
  Backquote: "`",
  Backslash: "\\",
  BracketLeft: "[",
  BracketRight: "]",
  Comma: ",",
  Equal: "=",
  Minus: "-",
  Period: ".",
  Quote: "'",
  Semicolon: ";",
  Slash: "/",
};
const KEY_NAMES = { " ": "space", "+": "plus" };
const MODIFIER_KEYS = new Set(["Alt", "AltGraph", "CapsLock", "Control", "Fn", "Meta", "Shift"]);

/* The chord of a key press, or null for a modifier alone. Letters and bare
   symbols go by what the layout types. The key's position counts only where
   the typed character says nothing: with Option, which types glyphs on
   macOS, for symbols held with Shift, and on layouts without Latin letters. */
const chordOf = (event, mac) => {
  if (MODIFIER_KEYS.has(event.key) || event.key === "Unidentified") return null;
  const mod = mac ? event.metaKey : event.ctrlKey;
  const ctrl = mac && event.ctrlKey;
  const held = mod || ctrl || event.altKey;
  let key = event.key.toLowerCase();
  if (!/^[a-z]$/.test(key)) {
    const named = event.key.length > 1 && event.key !== "Dead";
    const unclear = event.altKey || event.key === "Dead" || (held && event.shiftKey) || key > "~";
    const physical = /^(?:Key|Digit)(.)$/.exec(event.code)?.[1].toLowerCase() ?? PHYSICAL_KEYS[event.code];
    if (!named && unclear && physical) key = physical;
  }
  /* Shift is part of a bare symbol such as `?`, not a modifier beside it. */
  const shift = event.shiftKey && (held || key.length > 1 || /^[a-z]$/.test(key));
  const modifiers = [mod && "mod", ctrl && "ctrl", event.altKey && "alt", shift && "shift"];
  return [...modifiers, KEY_NAMES[key] ?? key].filter(Boolean).join("+");
};

/* Typing here takes every key without the main modifier. On macOS that
   includes Control, which moves and deletes text there. */
const takesText = (element) =>
  element instanceof HTMLElement && (element.isContentEditable || element.matches("input, textarea, select"));

// oxlint-disable-next-line no-unused-vars
const listen = async (channel) => {
  const mac = /mac|iphone|ipad/i.test(navigator.platform);
  const leftFits = window.matchMedia("(width >= 760px)");
  const rightFits = window.matchMedia("(width >= 1180px)");
  const places = {
    ".work-toggle": "row",
    "[role=tab]": "tab",
    "[data-side] .side-step": "step",
    "[data-side] [data-item]": "side",
    ".attention-pane": "pane",
  };
  let bindings = {};
  let recording = false;

  /* The Windows or Super key belongs to the desktop. */
  const ignored = (event) => event.isComposing || (!mac && event.metaKey);

  /* Recording comes first and keeps the key from everything else. */
  const record = (event) => {
    if (!recording || ignored(event)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    const chord = chordOf(event, mac);
    if (chord !== null && !event.repeat) channel.send({ type: "recorded", chord });
  };

  const run = (event) => {
    if (recording || event.defaultPrevented || ignored(event)) return;
    if (takesText(event.target) && !(mac ? event.metaKey : event.ctrlKey)) return;
    const binding = bindings[chordOf(event, mac)];
    if (binding === undefined) return;
    event.preventDefault();
    if (event.repeat && !binding.repeats) return;
    const focused = document.activeElement;
    const selector = Object.keys(places).find((selector) => focused?.closest(selector) != null);
    channel.send({
      type: "run",
      command: binding.command,
      item: focused?.closest("[data-item]")?.dataset.item ?? null,
      request: focused?.closest("[data-request]")?.dataset.request ?? null,
      source: focused?.closest("[data-source]")?.dataset.source ?? null,
      place: places[selector] ?? "elsewhere",
      fits: { left: leftFits.matches, right: rightFits.matches },
    });
  };

  window.addEventListener("keydown", record, true);
  document.addEventListener("keydown", run);
  try {
    channel.send({ type: "ready", mac });
    for (;;) ({ bindings, recording } = await channel.recv());
  } finally {
    window.removeEventListener("keydown", record, true);
    document.removeEventListener("keydown", run);
  }
};
