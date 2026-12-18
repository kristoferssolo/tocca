# Architecture

## How Dioxus fullstack runs on desktop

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

## What tocca does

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
