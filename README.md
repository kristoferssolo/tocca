# tocca

One inbox for the Jira tickets, GitHub pull requests, and Slack threads that
are waiting on you. A ticket and everything that mentions its key form one
thread; the sidebar shows only the threads where it is your move.

## Usage

Run `tocca` without arguments to open the desktop app on macOS or Linux.
Settings (the gear at the bottom of the left sidebar, or Cmd+, on macOS and
Ctrl+, on Linux) edits `~/.config/tocca/config.toml` and opens by itself when
that file is missing or invalid. On Linux, an absolute `XDG_CONFIG_HOME` moves
that default to `$XDG_CONFIG_HOME/tocca/config.toml`. `TOCCA_CONFIG` overrides
the path on both platforms. Saving restarts the sources with the new settings.
The file stays the source of truth, so hand edits keep working and a save
rewrites only the settings that changed, keeping comments.

By default, the SQLite database lives at
`~/Library/Application Support/tocca/tocca.sqlite3` on macOS, and at
`$XDG_DATA_HOME/tocca/tocca.sqlite3` (when `XDG_DATA_HOME` is absolute) or
`~/.local/share/tocca/tocca.sqlite3` on Linux. An explicit `database_path` in
the config file overrides the default. On Linux, if `XDG_DATA_HOME` is unset or
relative and only an earlier `~/Library/Application Support/tocca/tocca.sqlite3`
file exists, tocca keeps using that file.

Settings can save each source token and test it with one read-only request.
To save a token from a terminal, run `tocca auth jira`, `tocca auth github`,
or `tocca auth slack`. Each command hides the token as you type. Tokens live
in your login Keychain on macOS and in the desktop Secret Service on Linux.
Linux requires `secret-tool` (`libsecret-tools` on Debian/Ubuntu) and an
unlocked Secret Service such as GNOME Keyring. There is no plaintext fallback,
and tokens never go into the config file or the database.

### Needs attention

The app opens on every reply, review, and fix that waits on you, one line each
even when several belong to the same ticket. Respond holds questions, Act holds
other steps such as reviews and failing checks, and Continue holds your own
work, which the count leaves out. The selected line shows its source beside the
list. Done there clears that source only. The menu beside it holds the other
ways to put work away, each with what brings it back: done with the whole work
item, waiting on a reply, and snooze. My work lists the same items by ticket.

### Keybindings

`0` opens Needs attention and `1` My work. `J` and `K` move between requests or
work items, and item keys such as `E` (settle), `S` (snooze), and `W` (waiting)
act on the focused item, or on the one in the right sidebar when none has focus.
`?` lists every key under Settings, Keybindings, where a click on a key records
a new one. Changes save at once in the webview's storage, not in `config.toml`.
Keys without Cmd (Ctrl on Linux) do nothing while you type in a field, and keys
the system or focus needs, such as Cmd+Q, Tab, and Enter, cannot be assigned.

While a standup draft is open, Cmd+S saves it, Cmd+Shift+C copies it,
Cmd+Shift+D drafts it again, and Cmd+Shift+X closes it, also while you type in
it. Opening the draft has no key until you set one. Every standup you save is
kept, and a draft for a later meeting leaves out the finished work it reported.

### Logs

When a source stops syncing, syncs slowly, or never starts, look in
`~/Library/Logs/tocca/tocca.log` on macOS (or open it with Console.app), or in
`$XDG_STATE_HOME/tocca/tocca.log` or `~/.local/state/tocca/tocca.log` on Linux.
The app shows the full error for each source in the inbox, and the log adds
what led up to it, including which sources started, failures by kind (such as
`timeout`, `auth`, `rate_limited`, or `http_503`), retry delays, recoveries,
slow fetches, and errors saving to the database. Successful syncs stay out of
it.

For one line per sync with its timing and counts, quit tocca and start it
with `TOCCA_LOG=debug`, such as `open --env TOCCA_LOG=debug -a tocca` on macOS
or `TOCCA_LOG=debug tocca` on Linux.
`RUST_LOG` changes only what stdout shows, dependencies included. The log
records no tokens, URLs, response bodies, or text from tickets, messages,
and notes at any level. It holds tocca's own events only, readable by you
alone, and moves to `tocca.log.1` at 5 MB, so the two files stay near
10 MB. If its folder cannot be written, or another tocca already writes
there, tocca still starts and logs to stdout only.

## Architecture

### How Dioxus fullstack runs on desktop

A server function such as `api::list_threads` compiles to two different
bodies, chosen by this crate's `server` feature:

- Without `server`, the body is an HTTP request to the function's endpoint.
  On desktop, `dioxus::launch` points those requests at
  `http://$DIOXUS_DEVSERVER_IP:$DIOXUS_DEVSERVER_PORT`, or
  `127.0.0.1:8080` when the variables are unset.
- With `server`, the body is the function itself, called directly. Outside an
  HTTP request it runs with an empty request context.

`dx` builds a separate server binary only when it detects fullstack: when the
`dioxus` dependency names the `fullstack` feature, or an enabled crate feature
lists `dioxus/fullstack` directly. It does not follow features transitively.
For a fullstack desktop app, `dx serve` builds the desktop client and the
server and runs both. In a release build the server binary lands next to a
`public` folder outside the `.app`, and nothing in the bundle starts it (per
the dioxus-cli 0.7.11 source). The Dioxus docs expect you to host the server
yourself and call `set_server_url` in the client. For a single-user app on one
computer, that means a second process, a port, and a local HTTP endpoint that any
local program could call to read Slack messages or move Jira tickets.

### What tocca does

The desktop app runs its server functions in its own process:

- The `desktop` feature enables `server`. Server function calls run their
  bodies in process, with no HTTP or port involved.
- `dioxus/fullstack` is enabled through `server`, `web`, and `mobile`, never
  on the `dioxus` dependency itself, so `dx serve` and `dx bundle` build only
  the desktop app for the default platform.
- Tokens and the Jira, GitHub, and Slack clients live in modules behind the
  `server` feature (`sources`, `store`, `fixtures`). The webview only receives
  rendered markup, so nothing secret reaches page scripts. Images attached
  to Jira tickets arrive as `data:` URLs: the backend downloads each one with
  the token when a panel first shows it, and keeps it in an `attachments`
  folder beside the database. Each new download drops files older than 30
  days, then the oldest ones past 200 MB.
- `dx serve --web` still works the usual fullstack way: a WebAssembly client
  that calls a separately built server over HTTP.

The cost is that every desktop build also compiles the server code, and the
client-only (HTTP) path of each server function is compiled only by the web
and mobile builds.

## Development

| Command        | What it does                                            |
| -------------- | ------------------------------------------------------- |
| `just run`     | Serve the desktop app with hot reloading                |
| `just web`     | Serve the browser client and its server                 |
| `just check`   | Formatting, lint, CSS, Clippy, tests, docs              |
| `just bundle`  | Bundle the release app for the native platform          |
| `just install` | Install the release app (`/Applications` or `~/.local`) |

On macOS, `just install` builds the release `.app` and copies it to
`/Applications`. On Linux, it installs `bin/tocca` and `lib/Tocca/assets`
under `~/.local`, and `TOCCA_INSTALL_DIR` overrides that prefix. Building on
Debian or Ubuntu requires `libwebkit2gtk-4.1-dev` and `libxdo-dev`.

`dx` compiles `tailwind.css` into `assets/tailwind.css` on every build. The
output is not tracked, but `asset!` needs it to compile, so run `just css`
before a plain `cargo build` in a fresh checkout. `just check` does this itself.

To browse the invented threads in `src/fixtures` without a config file or
tokens, set `TOCCA_FIXTURES=1` for a debug build, for example
`TOCCA_FIXTURES=1 just run`. Fixture threads are read-only. On both macOS and
Linux, `TOCCA_KEYCHAIN_SERVICE` applies only to debug builds and stores tokens
under that service name instead of `tocca`, keeping development separate from
live tokens.
