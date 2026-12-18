# tocca

One inbox for the Jira tickets, GitHub pull requests, and Slack threads
waiting on you. A ticket and everything mentioning its key form one work item;
the app opens on the replies, reviews, and fixes that need your move.

## Usage

Run `tocca` without arguments to open the desktop app on macOS or Linux.
Settings (the gear at the bottom of the left sidebar, or `Cmd+,` on macOS and
`Ctrl+,` on Linux) edits `config.toml` and opens automatically when that file
is missing or invalid. Hand edits stay intact; saving rewrites only changed
settings (keeping comments) and restarts the sources. See `config.example.toml`
for all options.

- **Config:** `~/.config/tocca/config.toml`, or
  `$XDG_CONFIG_HOME/tocca/config.toml` on Linux when `XDG_CONFIG_HOME` is
  absolute. `TOCCA_CONFIG` overrides the path on both platforms.
- **Database:** `~/Library/Application Support/tocca/tocca.sqlite3` on macOS;
  `$XDG_DATA_HOME/tocca/tocca.sqlite3` (when absolute) or
  `~/.local/share/tocca/tocca.sqlite3` on Linux. `database_path` in
  `config.toml` overrides this (takes effect after restarting `tocca`). On
  Linux, if `XDG_DATA_HOME` is unset or relative and only an earlier
  `~/Library/Application Support/tocca/tocca.sqlite3` exists, tocca keeps using
  it.
- **Tokens:** Save and test each token (one read-only request) in Settings, or
  run `tocca auth jira`, `tocca auth github`, or `tocca auth slack` (input is
  hidden). Tokens live in the macOS login Keychain or Linux Secret Service
  (requires `secret-tool` from `libsecret-tools` on Debian/Ubuntu or
  `libsecret` on Fedora/Arch, plus an unlocked service such as GNOME Keyring).
  There is no plaintext fallback, and tokens never go into `config.toml` or
  SQLite.

### Needs attention

The app opens on every reply, review, and fix waiting on you, one line each
even for the same ticket:

- **Respond:** questions waiting for a reply.
- **Act:** other steps, such as reviews and failing checks.
- **Continue:** your own work (excluded from the count).

The selected line shows its source beside the list. Done clears that source
only; the menu beside it holds the other ways to put work away, each showing
what brings it back (done with the whole work item, waiting on a reply, or
snooze). Outside Needs attention, open work is split by work item between My
work (what you have started) and Todo (asks you have not taken up).

### Keybindings

Shortcuts below use `Cmd` on macOS and `Ctrl` on Linux. Press `?` to open
Settings, Keybindings and click a key to rebind it; changes save immediately
in webview storage, not `config.toml`.

- **Navigation and items:** `0` opens Needs attention, `1` opens My work, and
  `J`/`K` move between rows. Item keys such as `E` (settle), `S` (snooze), and
  `W` (waiting) act on the focused item, or the right sidebar's item when none
  has focus.
- **Standup drafts:** While open (including while typing), `Cmd+S` saves,
  `Cmd+Shift+C` copies, `Cmd+Shift+D` drafts again, and `Cmd+Shift+X` closes.
  Opening the draft has no default key. Saved standups are kept, and later
  drafts omit finished work already reported.
- **Limits:** Keys without `Cmd` (`Ctrl` on Linux) do nothing while typing in
  a field, and system or focus keys (`Cmd+Q`, `Tab`, `Enter`) cannot be bound.

### Logs

Log file: `~/Library/Logs/tocca/tocca.log` on macOS (also viewable in
Console.app), or `$XDG_STATE_HOME/tocca/tocca.log` (when absolute) or
`~/.local/state/tocca/tocca.log` on Linux.

The inbox shows each source's full error; the log adds started sources,
failures by kind (`timeout`, `auth`, `rate_limited`, `http_503`), retry delays,
recoveries, slow fetches and saves, and database save errors. Other
successful syncs stay out at the default level.

- **Debug logging:** Restart with `TOCCA_LOG=debug`
  (`open --env TOCCA_LOG=debug -a tocca` on macOS, `TOCCA_LOG=debug tocca` on
  Linux) for one line per sync with timing and counts. `RUST_LOG` affects
  stdout only, dependencies included.
- **Privacy and rotation:** Holds tocca's own events only, never tokens, URLs,
  response bodies, or ticket, message, or note text. Readable only by your
  user, rotating to `tocca.log.1` at 5 MB (about 10 MB total). If the folder is
  unwritable or another `tocca` holds the lock, tocca logs to stdout only.

## Architecture

### How Dioxus fullstack runs on desktop

A server function such as `api::inbox` compiles to two bodies based on this
crate's `server` feature:

- Without `server`, it sends an HTTP request to
  `http://$DIOXUS_DEVSERVER_IP:$DIOXUS_DEVSERVER_PORT` (default
  `127.0.0.1:8080`).
- With `server`, it runs the function directly in process (with an empty
  request context outside HTTP).

`dx` builds a separate server binary only when `fullstack` is named directly on
the `dioxus` dependency or an enabled crate feature (not transitively). For a
fullstack desktop app, `dx serve` runs both binaries, while a release bundle
places the server next to `public` outside the `.app` without starting it.
Dioxus expects a hosted server reached via `set_server_url`. On a single-user
desktop machine, that would mean a second process, a local port, and an HTTP
endpoint any local program could call to read Slack messages or move Jira
tickets.

### What tocca does

The desktop app runs its server functions in process:

- `desktop` enables `server`, running server function calls directly with no
  HTTP or port.
- `dioxus/fullstack` is enabled only through `server`, `web`, and `mobile`,
  never on `dioxus`, so `dx serve` and `dx bundle` build only the desktop app
  by default.
- Backend modules sit behind their own features (`config` for tokens,
  `store`, `sync`, `standup`, and the `jira`, `github`, and `slack` clients),
  which `server` turns on together; `backend`, `logging`, and `fixtures` need
  `server` itself. The webview receives rendered markup, never secrets.
- Jira image attachments arrive as `data:` URLs: the backend downloads each
  with the Jira token on first display and caches it under `attachments/`
  beside the database, pruning files older than 30 days and then the oldest
  past 200 MB.
- `dx serve --web` still runs standard fullstack: a WebAssembly client calling
  a separate server over HTTP.

Tradeoff: desktop builds compile the server code, and the client-only HTTP path
compiles only in `web` and `mobile` builds.

## Development

| Command        | What it does                                            |
| -------------- | ------------------------------------------------------- |
| `just setup`   | Install the Rust toolchains and tools in `mise.toml`    |
| `just run`     | Serve the desktop app with hot reloading                |
| `just web`     | Serve the browser client and its server                 |
| `just check`   | Formatting, lint, CSS, Clippy, tests, docs              |
| `just bundle`  | Bundle the release app for the native platform          |
| `just install` | Install the release app (`/Applications` or `~/.local`) |

- **Install:** On macOS, `just install` copies the release `.app` to
  `/Applications`. On Linux, it installs `bin/tocca` and `lib/Tocca/assets`
  under `~/.local`. `TOCCA_INSTALL_DIR` overrides the destination on both
  platforms. Debian/Ubuntu builds require `libwebkit2gtk-4.1-dev` and
  `libxdo-dev`.
- **Tailwind CSS:** `dx` compiles `tailwind.css` into `assets/tailwind.css` on
  every build. The output is untracked but needed by `asset!`, so run
  `just css` before a plain `cargo build` in a fresh checkout (`just check`
  runs it automatically).
- **Debug overrides:** Set `TOCCA_FIXTURES=1` (for example,
  `TOCCA_FIXTURES=1 just run`) to browse the read-only invented threads in
  `src/fixtures` without a config or tokens. Set `TOCCA_KEYCHAIN_SERVICE` on
  macOS or Linux to store tokens under that service name instead of `tocca`.
  Both apply only to debug builds.

## Releasing

Releases are GitHub releases with notes written by git-cliff from the merged
pull requests (`cliff.toml`). Each pull request is listed once, under the most
significant Conventional Commit type in its squashed body.

1. On a branch from main, run `just bump 1.2.3`. It sets the version in
   `Cargo.toml` and `Cargo.lock` and regenerates `CHANGELOG.md`. Merge it
   through a pull request.
2. On the updated main, run `just release`. It tags `v1.2.3` and pushes the
   tag, and the Release workflow publishes the notes for that tag.

The workflow refuses a tag that does not match `Cargo.toml` or is not on main.
Preview unreleased notes with `git cliff --unreleased`.
