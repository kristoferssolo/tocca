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
runs when a pull request that changes the packaging or dependencies opens, so a
version bump is packaged before it is tagged. Those packages are attached to the
workflow run.

Later pushes to the pull request do not run it again. If they touch the
packaging, run it by hand before merging, for one platform or `all`:

```sh
gh workflow run package.yml --ref "$(git branch --show-current)" -f platform=linux
```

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
