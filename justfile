set shell := ["bash", "-euo", "pipefail", "-c"]

alias b := build
alias c := check
alias f := fmt
alias m := migrate
alias r := run
alias t := test

# List available recipes
default:
    @just --list

# Run the full pre-commit workflow
[group("checks")]
ci: fmt check

# Run formatting, lint, Clippy, test, and documentation checks
[group("checks")]
check: fmt-check lint css clippy test doc

# `imports_granularity` in rustfmt.toml is unstable, so formatting uses a pinned
# nightly rustfmt while builds stay on the toolchain in rust-toolchain.toml.
rustfmt_toolchain := "nightly-2026-11-19"
# sleek reads stdin when invoked without arguments
sqlx_fmt := 'sqrub --quiet --min-hashes 1 --formatter sleek src'
database_url := env("DATABASE_URL", "sqlite://target/tocca.sqlite3")

# The second SQL pass restores indentation after rustfmt.
# Format Rust, `rsx!` markup, inline SQL, and web and config files; if SQL changes, run `just prepare` and commit `.sqlx`
[group("checks")]
fmt:
    {{ sqlx_fmt }}
    cargo +{{ rustfmt_toolchain }} fmt --all
    dx fmt
    {{ sqlx_fmt }}
    oxfmt --write

# `dx fmt --check` rewrites the files it reports (dioxus-cli 0.7.11), so each
# file is compared with what the formatter prints for it instead.
# Fail if anything is unformatted
[group("checks")]
fmt-check:
    #!/usr/bin/env bash
    set -euo pipefail
    cargo +{{ rustfmt_toolchain }} fmt --all -- --check
    {{ sqlx_fmt }} --check
    oxfmt --check
    status=0
    while IFS= read -r -d '' file; do
        diff --unified "$file" <(dx fmt --file - < "$file") || status=1
    done < <(git ls-files -z --cached --others --exclude-standard '*.rs')
    exit "$status"

# The app has no JavaScript yet, so an empty file set is not an error.
# Lint JavaScript and TypeScript
[group("checks")]
lint:
    oxlint --deny-warnings --no-error-on-unmatched-pattern

# `asset!` needs assets/tailwind.css at compile time. It is generated, so it is
# not tracked; `dx serve` and `dx build` also regenerate it.
# Compile tailwind.css into assets/tailwind.css
[group("checks")]
css:
    tailwindcss --input tailwind.css --output assets/tailwind.css

# A server function compiles to a network call in the client and to its body in
# the server, so each side is linted with its own features.
# Lint the desktop client and the server
[group("checks")]
clippy:
    cargo clippy --all-targets -- --deny warnings
    cargo clippy --all-targets --no-default-features --features server -- --deny warnings

# The server build compiles every module, including the server-only ones.
# Run the test suite
[group("checks")]
test *ARGS:
    cargo nextest run --no-default-features --features server --no-tests=warn {{ ARGS }}

# Build documentation, including private items
[group("checks")]
doc:
    RUSTDOCFLAGS="-D warnings" cargo doc --document-private-items --no-deps

# Serve the desktop app with hot reloading
[group("run")]
run *ARGS:
    dx serve {{ ARGS }}

# Serve the web app with hot reloading
[group("run")]
web *ARGS:
    dx serve --web {{ ARGS }}

# Build the release app
[group("build")]
build:
    dx build --release

# Bundle the release app into a macOS application
[group("build")]
bundle:
    dx bundle --release

# Watch the crate during development
[group("development")]
watch:
    bacon

# Create the database if missing and apply pending migrations
[group("db")]
migrate:
    mkdir -p target
    DATABASE_URL={{ quote(database_url) }} cargo sqlx database create
    DATABASE_URL={{ quote(database_url) }} cargo sqlx migrate run

# Regenerate the offline SQLx query cache (.sqlx)
[group("db")]
prepare: migrate
    DATABASE_URL={{ quote(database_url) }} cargo sqlx prepare -- --all-targets --no-default-features --features server

# Drop, recreate, and re-migrate the database
[group("db")]
db-reset:
    mkdir -p target
    DATABASE_URL={{ quote(database_url) }} cargo sqlx database reset -y

# Show dependency updates without modifying Cargo.lock
[group("dependencies")]
outdated:
    cargo update --dry-run --verbose

# Update dependencies within Cargo.toml constraints
[group("dependencies")]
update:
    cargo update

# Audit dependencies for known advisories
[group("dependencies")]
audit:
    cargo audit

# Remove build artifacts
[group("maintenance")]
clean:
    cargo clean

# mise builds cargo tools outside the checkout, where rust-toolchain.toml does not apply,
# so RUSTUP_TOOLCHAIN passes the repository toolchain to them.
# Install the Rust toolchain and the tools pinned in mise.toml
[group("maintenance")]
setup:
    rustup toolchain install
    rustup toolchain install {{ rustfmt_toolchain }} --profile minimal --component rustfmt
    toolchain="$(rustup show active-toolchain)"; RUSTUP_TOOLCHAIN="${toolchain%% *}" mise install
