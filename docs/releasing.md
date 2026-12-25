# Releasing

Releases are GitHub releases with notes written by git-cliff from the merged
pull requests (`cliff.toml`). Each pull request is listed once, under the most
significant Conventional Commit type in its squashed body.

1. On a branch from main, run `just bump 1.2.3`. It sets the version in
   `Cargo.toml` and `Cargo.lock` and regenerates `CHANGELOG.md`. Merge it
   through a pull request.
2. On the updated main, run `just release`. It tags `v1.2.3` and pushes the
   tag, and the Release workflow publishes the notes and packages for that
   tag.

The workflow refuses a tag that does not match `Cargo.toml` or is not on main.
Preview unreleased notes with `git cliff --unreleased`.

## Packages

The Package workflow runs `just package` on each platform, then installs and
starts the result. The release is created only when all of them pass. It also
runs on pull requests that change the packaging or dependencies, so a version
bump is packaged before it is tagged. Those packages are attached to the
workflow run.

Each package carries `LICENSE-MIT`, `LICENSE-APACHE`, `THIRD-PARTY-NOTICES.txt`,
and the crate licenses that `just licenses` collects. A crate under a license
missing from `about.toml` fails the build. Add copied code, icons, and bundled
libraries to `THIRD-PARTY-NOTICES.txt` by hand.

| Platform              | Packages                                                       |
| --------------------- | -------------------------------------------------------------- |
| macOS (Apple silicon) | `tocca-macos-arm64.dmg`                                        |
| Windows (x64)         | `tocca-windows-x64-setup.exe`, for the current user            |
| Linux (x64)           | `tocca-linux-x64.deb` and `tocca-linux-x64.tar.gz`, glibc 2.39 |

The macOS app has only an ad-hoc signature and the Windows installer has none,
so both systems warn on first launch. `dx bundle` signs and notarizes the macOS
app when `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_ID`,
`APPLE_PASSWORD`, and `APPLE_TEAM_ID` are set, which needs a paid Apple
Developer account and `hardened_runtime = true` in `Dioxus.toml`.
