set shell := ["bash", "-euo", "pipefail", "-c"]

alias b := build
alias c := check
alias f := fmt
alias i := install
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
    jobs="$(nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 4)"
    git ls-files -z --cached --others --exclude-standard '*.rs' \
        | xargs -0 -n 1 -P "$jobs" bash -c 'diff --unified "$1" <(dx fmt --file - < "$1")' _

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
clippy: clippy-desktop clippy-server

# Lint the desktop client
[group("checks")]
clippy-desktop:
    cargo clippy --all-targets -- --deny warnings

# Lint the server
[group("checks")]
clippy-server:
    cargo clippy --all-targets --no-default-features --features server -- --deny warnings

# The server build compiles every module, including the server-only ones.
# `--lib --tests` skips building the binary target (CLI tests live in `tocca::cli`),
# avoiding a second compilation of the library crate on every test run.
# Run the test suite
[group("checks")]
test *ARGS:
    cargo nextest run --lib --tests --no-default-features --features server --no-tests=warn {{ ARGS }}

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

# Bundle the release app for the current platform
[group("build")]
bundle:
    dx bundle --release

install_dir := env("TOCCA_INSTALL_DIR", "/Applications")

# Bundle the release app and install it, replacing an earlier copy
[macos]
[group("build")]
install:
    #!/usr/bin/env bash
    set -euo pipefail
    out_dir=target/install
    rm -rf "$out_dir"
    dx bundle --release --package-types macos --out-dir "$out_dir"
    app="$(find "$out_dir" -name '*.app' -prune -print -quit)"
    if [[ -z "$app" ]]; then
        echo "dx bundle produced no .app in $out_dir" >&2
        exit 1
    fi
    target_app={{ quote(install_dir) }}/"$(basename "$app")"
    rm -rf "$target_app"
    ditto "$app" "$target_app"
    echo "Installed $target_app"

# Install the binary and the assets Dioxus loads relative to it
[linux]
[group("build")]
install: build
    #!/usr/bin/env bash
    set -euo pipefail
    app="${CARGO_TARGET_DIR:-target}/dx/tocca/release/linux/app"
    prefix="${TOCCA_INSTALL_DIR:-$HOME/.local}"
    # Match the case of Dioxus's compiled product name.
    install -d "$prefix/lib/Tocca/assets"
    cp -R "$app/assets/." "$prefix/lib/Tocca/assets/"
    install -Dm755 "$app/tocca" "$prefix/bin/tocca"
    echo "Installed $prefix/bin/tocca"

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

# Fail if a query is missing from the offline SQLx query cache (.sqlx) or differs from it; unused entries only warn
[group("db")]
prepare-check: migrate
    DATABASE_URL={{ quote(database_url) }} cargo sqlx prepare --check -- --all-targets --no-default-features --features server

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
