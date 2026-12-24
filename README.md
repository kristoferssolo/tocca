# tocca

One inbox for the Jira tickets, GitHub pull requests, and Slack threads
waiting on you. A ticket and everything mentioning its key form one work item;
the app opens on the replies, reviews, and fixes that need your move.

![tocca moving through Needs attention and opening My work](docs/media/demo.gif)

## Install

With `just`, `rustup`, and `mise` installed, run these commands from the repository root.

```sh
just setup
just install
```

On macOS, `just install` copies the release `.app` to `/Applications`. On Linux,
it installs `bin/tocca` and `lib/Tocca/assets` under `~/.local`.
`TOCCA_INSTALL_DIR` overrides the destination on both platforms. Debian/Ubuntu
builds require `libwebkit2gtk-4.1-dev` and `libxdo-dev`.

## Setup

Settings (the gear at the bottom of the left sidebar, or `Cmd+,` on macOS and
`Ctrl+,` on Linux) edits `config.toml` and opens automatically when that file
is missing or invalid. Hand edits stay intact; saving rewrites only changed
settings (keeping comments) and restarts the sources. See
[`config.example.toml`](config.example.toml) for all options.

- **Config:** `~/.config/tocca/config.toml`, or
  `$XDG_CONFIG_HOME/tocca/config.toml` on Linux when `XDG_CONFIG_HOME` is
  absolute. `TOCCA_CONFIG` overrides the path on both platforms.
- **Tokens:** Save and test each token (one read-only request) in Settings, or
  run `tocca auth jira`, `tocca auth github`, or `tocca auth slack` (input is
  hidden). Tokens live in the macOS login Keychain or Linux Secret Service
  (requires `secret-tool` from `libsecret-tools` on Debian/Ubuntu or
  `libsecret` on Fedora/Arch, plus an unlocked service such as GNOME Keyring).
  Marking drafts ready needs a GitHub token that can write to pull requests;
  everything else on GitHub only reads. There is no plaintext fallback, and tokens never go into `config.toml` or
  SQLite.

## Usage

Run `tocca` without arguments to open the desktop app on macOS or Linux. The
app opens on Needs attention with every reply, review, and fix waiting on you,
one line each even for the same ticket:

- **Respond:** questions waiting for a reply.
- **Act:** other steps, such as reviews and failing checks.
- **Continue:** your own work (excluded from the count).

The selected line shows its source beside the list. Done clears that source
only; the menu beside it holds the other ways to put work away, each showing
what brings it back (done with the whole work item, waiting on a reply, or
snooze). Outside Needs attention, open work is split by work item between My
work (what you have started) and Todo (asks you have not taken up).

On your own draft pull request, "Mark ready and share" marks it ready for
review on GitHub and posts it to the review channel in one step. A stack with
drafts can go out together in one post, bottom first.

## Keybindings

Shortcuts below use `Cmd` on macOS and `Ctrl` on Linux. Press `?` to open
Settings, Keybindings and click a key to rebind it; changes save immediately
in webview storage, not `config.toml`.

- **Navigation and items:** `0` opens Needs attention, `1` opens My work, and
  `J`/`K` move between rows. Item keys such as `E` (settle), `S` (snooze), and
  `W` (waiting) act on the focused item, or the right sidebar's item when none
  has focus.
- **Standup drafts:** While open (including while typing), `Cmd+S` saves,
  `Cmd+Shift+C` copies, `Cmd+Shift+D` drafts again, and `Cmd+Shift+X` closes.
  Opening the draft has no default key. Copying also saves. Saved standups are
  kept, and later drafts omit finished work already reported.
- **Limits:** Keys without `Cmd` (`Ctrl` on Linux) do nothing while typing in
  a field, and system or focus keys (`Cmd+Q`, `Tab`, `Enter`) cannot be bound.

## Documentation

- [Troubleshooting](docs/troubleshooting.md) (logs and database paths)
- [Architecture](docs/architecture.md) (desktop runtime, features, attachment cache)
- [Development](docs/development.md) (`just` recipes, Tailwind CSS, debug overrides)
- [Releasing](docs/releasing.md) (version bumps, tags, GitHub releases)
