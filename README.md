# tocca

One inbox for the Jira tickets, GitHub pull requests, and Slack threads that
are waiting on you. A ticket and everything that mentions its key form one
thread; the sidebar shows only the threads where it is your move.

## Usage

Run `tocca` without arguments to open the desktop app. Settings (the gear in
the header, or Cmd+,) edits `~/.config/tocca/config.toml` and opens by itself
when that file is missing or invalid. Saving restarts the sources with the new
settings. The file stays the source of truth: hand edits keep working, and a
save rewrites only the settings that changed, keeping comments. Set
`TOCCA_CONFIG` to use another file.

Settings also stores each source token in your login Keychain and can test
it with one read-only request. On macOS, `tocca auth jira`, `tocca auth github`,
or `tocca auth slack` does the same from a terminal, hiding the token as you
type. Tokens never go into the config file or the database.

### Logs

When a source stops syncing, syncs slowly, or never starts, look in
`~/Library/Logs/tocca/tocca.log` (`$XDG_STATE_HOME/tocca` or
`~/.local/state/tocca` on other systems), or open it with Console.app. The
app shows the full error for each source in the inbox; the log adds what led
up to it: which sources started, failures by kind (such as `timeout`,
`auth`, `rate_limited`, or `http_503`), retry delays, recoveries, slow
fetches, and errors saving to the database. Successful syncs stay out of it.

For one line per sync with its timing and counts, quit tocca and start it
with `TOCCA_LOG=debug`, for example `open --env TOCCA_LOG=debug -a tocca`.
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
Mac, that means a second process, a port, and a local HTTP endpoint that any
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
| `just bundle`  | Build the release `.app`                                |
| `just install` | Build the release `.app` and copy it to `/Applications` |

`dx` compiles `tailwind.css` into `assets/tailwind.css` on every build. The
output is not tracked, but `asset!` needs it to compile, so run `just css`
before a plain `cargo build` in a fresh checkout. `just check` does this itself.

To browse the invented threads in `src/fixtures` without a config file or
tokens, set `TOCCA_FIXTURES=1` for a debug build, for example
`TOCCA_FIXTURES=1 just run`. Fixture threads are read-only. A debug build reads and writes tokens under the
Keychain service named by `TOCCA_KEYCHAIN_SERVICE` instead of `tocca`, so
development can leave the real tokens alone.
