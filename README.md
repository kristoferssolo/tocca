# tocca

One inbox for the Jira tickets, GitHub pull requests, and Slack threads
waiting on you. A ticket and everything mentioning its key form one work item;
the app opens on the replies, reviews, and fixes that need your move.

![tocca finishing the steps of a work item one after another](docs/media/demo.gif)

## Install

| Platform              | Download                                                                                                                    |
| --------------------- | --------------------------------------------------------------------------------------------------------------------------- |
| macOS (Apple silicon) | [tocca-macos-arm64.dmg](https://github.com/kristoferssolo/tocca/releases/latest/download/tocca-macos-arm64.dmg)             |
| Windows (x64)         | [tocca-windows-x64-setup.exe](https://github.com/kristoferssolo/tocca/releases/latest/download/tocca-windows-x64-setup.exe) |
| Debian, Ubuntu (x64)  | [tocca-linux-x64.deb](https://github.com/kristoferssolo/tocca/releases/latest/download/tocca-linux-x64.deb)                 |
| Other Linux (x64)     | [tocca-linux-x64.tar.gz](https://github.com/kristoferssolo/tocca/releases/latest/download/tocca-linux-x64.tar.gz)           |

The downloads are not signed with a paid developer certificate, so the first
launch needs your approval:

- **macOS:** Open the app once, then choose Open Anyway in System Settings,
  Privacy & Security.
- **Windows:** Choose More info, then Run anyway.

On Linux, the binary needs glibc 2.39 or later (Ubuntu 24.04, Debian 13). The
archive also needs WebKitGTK 4.1 (`webkit2gtk-4.1` on Arch, `webkit2gtk4.1` on Fedora). To install
it for your user, run `tar -xzf tocca-linux-x64.tar.gz -C ~/.local`.

### From source

With `just`, `rustup`, and `mise` installed, run these commands from the repository root.

```sh
just setup
just install
```

On macOS, `just install` copies the `.app` to `/Applications`. On Linux,
it installs `bin/tocca` and `lib/Tocca/assets` under `~/.local`.
`TOCCA_INSTALL_DIR` overrides the destination on both platforms. On Windows, it
runs the installer it builds, and `just` needs Git Bash on `PATH`. Debian/Ubuntu
builds require `libwebkit2gtk-4.1-dev` and `libxdo-dev`.

## Setup

Settings (the gear at the bottom of the left sidebar, or `Cmd+,` on macOS and
`Ctrl+,` elsewhere) edits `config.toml` and opens automatically when that file
is missing or invalid. Hand edits stay intact; saving rewrites only changed
settings (keeping comments) and restarts the sources. See
[`config.example.toml`](config.example.toml) for all options.

- **Config:** `~/.config/tocca/config.toml`, or
  `$XDG_CONFIG_HOME/tocca/config.toml` on Linux when `XDG_CONFIG_HOME` is
  absolute. On Windows, `%APPDATA%\tocca\config.toml`. `TOCCA_CONFIG` overrides
  the path on every platform.
- **Tokens:** Save and test each token (one read-only request) in Settings, or
  run `tocca auth jira`, `tocca auth github`, or `tocca auth slack` (input is
  hidden; macOS and Linux only). Tokens live in the macOS login Keychain,
  Windows Credential Manager, or Linux Secret Service (requires `secret-tool`
  from `libsecret-tools` on Debian/Ubuntu or `libsecret` on Fedora/Arch, plus
  an unlocked service such as GNOME Keyring).
  Marking drafts ready and asking for reviews need a GitHub token that can write to pull requests;
  everything else on GitHub only reads. There is no plaintext fallback, and tokens never go into `config.toml` or
  SQLite.

## Usage

Run `tocca` without arguments, or start it like any other app. The left sidebar
lists your work, one row per work item:

- **Your move:** items that need a reply, a review, a fix, or your own work,
  with the people waiting for an answer first.
- **Their move:** items waiting on someone else.
- **Snoozed** and **Settled:** work you put away.
- **Lists:** other views, such as My work, Todo, PR reviews, and My PRs.

The selected item unfolds its ticket and its steps, and the main pane shows one
of them at a time with its source. Done clears that source and goes on to the next step; the
menu beside it holds the other ways to put work away, each showing what brings
it back (done with the whole work item, waiting on a reply, or snooze). Click
the item's name above a step to open all its sources at once.

On your own draft pull request, "Mark ready and share" marks it ready for
review on GitHub and posts it to the review channel in one step. A stack with
drafts can go out together in one post, bottom first.

The same button asks for reviews. It starts with the people you asked on at
least half of your last ten pull requests with review requests in that
repository; the arrow beside it opens the list to change them. Open pull
requests show how many reviewers approved, and changes to that list go to
GitHub only when you press "Update reviewers".

## Keybindings

Shortcuts below use `Cmd` on macOS and `Ctrl` on Linux and Windows. Press `?`
to open Settings, Keybindings and click a key to rebind it; changes save
immediately in webview storage, not `config.toml`.

- **Navigation and items:** `0` opens Your move, `1` opens My work, `J`/`K` move
  between items, and `[`/`]` move between an item's steps. Item keys such as `E`
  (settle), `S` (snooze), and `W` (waiting) act on the focused item, or on the
  one the main pane shows when none has focus.
- **Standup drafts:** While open (including while typing), `Cmd+S` saves,
  `Cmd+Shift+C` copies, `Cmd+Shift+D` drafts again, and `Cmd+Shift+X` closes.
  Opening the draft has no default key. Copying also saves. Saved standups are
  kept, and later drafts omit finished work already reported.
- **Limits:** Keys without `Cmd` (`Ctrl` on Linux and Windows) do nothing while
  typing in a field, and system or focus keys (`Cmd+Q`, `Tab`, `Enter`) cannot
  be bound.

## Documentation

- [Troubleshooting](docs/troubleshooting.md) (logs and database paths)
- [Architecture](docs/architecture.md) (desktop runtime, features, attachment cache)
- [Development](docs/development.md) (`just` recipes, Tailwind CSS, debug overrides)
- [Releasing](docs/releasing.md) (version bumps, tags, packages, GitHub releases)

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. Code, icons, and styles from other
projects are listed in [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
