# Troubleshooting

## Logs

Log file: `~/Library/Logs/tocca/tocca.log` on macOS (also viewable in
Console.app), `%LOCALAPPDATA%\tocca\logs\tocca.log` on Windows, or
`$XDG_STATE_HOME/tocca/tocca.log` (when absolute) or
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

## Database

`~/Library/Application Support/tocca/tocca.sqlite3` on macOS;
`%LOCALAPPDATA%\tocca\tocca.sqlite3` on Windows;
`$XDG_DATA_HOME/tocca/tocca.sqlite3` (when absolute) or
`~/.local/share/tocca/tocca.sqlite3` on Linux. `database_path` in `config.toml`
overrides this (takes effect after restarting `tocca`). On Linux, if
`XDG_DATA_HOME` is unset or relative and only an earlier
`~/Library/Application Support/tocca/tocca.sqlite3` exists, tocca keeps using
it.
