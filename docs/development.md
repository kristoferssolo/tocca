# Development

| Command        | What it does                                            |
| -------------- | ------------------------------------------------------- |
| `just setup`   | Install the Rust toolchains and tools in `mise.toml`    |
| `just run`     | Serve the desktop app with hot reloading                |
| `just web`     | Serve the browser client and its server                 |
| `just check`   | Formatting, lint, CSS, Clippy, tests, docs              |
| `just bench`   | Run the benchmarks and print their timings              |
| `just bundle`  | Bundle the release app for the native platform          |
| `just package` | Build the native packages that a release publishes      |
| `just install` | Install a quicker build (`/Applications` or `~/.local`) |

Run `just --list` to see all recipes.

On macOS and Linux, `just install` uses the `local` profile, which skips
link-time optimization to rebuild quickly. `just bundle` and `just package` use
the `release` profile.

- [Install from source](../README.md#install) for prerequisites and install paths.
- **Tailwind CSS:** `dx` compiles `tailwind.css` into `assets/tailwind.css` on
  every build. The output is untracked but needed by `asset!`, so run
  `just css` before a plain `cargo build` in a fresh checkout (`just check`
  runs it automatically).
- **Debug overrides:** Set `TOCCA_FIXTURES=1` (for example,
  `TOCCA_FIXTURES=1 just run`) to browse the read-only invented threads in
  `src/fixtures` without a config or tokens. Set `TOCCA_KEYCHAIN_SERVICE` to
  store tokens under that service name instead of `tocca`.
  Both apply only to debug builds.
