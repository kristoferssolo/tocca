# Releasing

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
