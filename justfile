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

# `dx fmt --check` rewrites the files it reports (dioxus-cli 0.7.10), so each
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

# Run the benchmarks one at a time and print their timings
[group("checks")]
bench *ARGS:
    cargo nextest run --lib --cargo-profile local --no-default-features --features server --run-ignored only --test-threads 1 --no-capture {{ ARGS }}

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
bundle: licenses
    dx bundle --release

crate_licenses := "target/licenses/CRATE-LICENSES.txt"

# `--frozen` reads the licenses from the fetched crates alone, so the result does
# not depend on a web service. It takes about ten seconds, so it is skipped while
# the file is newer than everything it is made from.
# Collect the licenses of the crates in the released app
[group("build")]
licenses:
    @for input in Cargo.toml Cargo.lock about.toml about.hbs mise.toml; do \
        [[ {{ crate_licenses }} -nt "$input" ]] || exec just _generate-licenses; \
    done

[private]
_generate-licenses:
    mkdir -p target/licenses
    cargo fetch --locked
    cargo about generate --frozen --fail --features static-openssl --output-file {{ crate_licenses }} about.hbs

# The release workflow uploads what `just package` leaves here. The names have
# no version, so links to the latest release keep working.
package_dir := "target/package"

# Package the release app as published: a disk image
[macos]
[group("build")]
package: licenses
    rm -rf {{ package_dir }}
    dx bundle --release --locked --package-types dmg --out-dir {{ package_dir }}/bundle
    mv {{ package_dir }}/bundle/*.dmg {{ package_dir }}/tocca-macos-arm64.dmg
    rm -rf {{ package_dir }}/bundle

# dx can also write an AppImage, but it leaves out the WebKitGTK helper
# processes, so the result starts only where the same WebKitGTK is installed.
# Package the release app as published: a .deb, and an archive for other distributions
[linux]
[group("build")]
package: licenses
    #!/usr/bin/env bash
    set -euo pipefail
    out={{ package_dir }}
    rm -rf "$out"
    # The archive ships libxdo beside the assets, because its library name
    # differs between distributions. The .deb depends on the system's copy.
    dx bundle --release --locked --features static-openssl --package-types deb --out-dir "$out/bundle" \
        --rustc-args='-Clink-arg=-Wl,-rpath,$ORIGIN/../lib/Tocca'
    mv "$out"/bundle/*.deb "$out/tocca-linux-x64.deb"
    (cd "$out/bundle" && ar x ../tocca-linux-x64.deb data.tar.gz && tar -xzf data.tar.gz)
    libxdo="$(ldd "$out/bundle/usr/bin/tocca" | awk '/libxdo/ { print $3 }')"
    install -m 644 "$libxdo" "$out/bundle/usr/lib/Tocca/"
    tar -czf "$out/tocca-linux-x64.tar.gz" --owner=0 --group=0 -C "$out/bundle/usr" bin lib share
    rm -rf "$out/bundle"

# Package the release app as published: an installer
[windows]
[group("build")]
package: licenses
    rm -rf {{ package_dir }}
    dx bundle --release --locked --package-types nsis --out-dir {{ package_dir }}/bundle
    mv {{ package_dir }}/bundle/*-setup.exe {{ package_dir }}/tocca-windows-x64-setup.exe
    rm -rf {{ package_dir }}/bundle

install_dir := env("TOCCA_INSTALL_DIR", "/Applications")

# The `local` profile in Cargo.toml trades some optimization for build time.
# Bundle the app and install it, replacing an earlier copy
[macos]
[group("build")]
install: licenses
    #!/usr/bin/env bash
    set -euo pipefail
    out_dir=target/install
    rm -rf "$out_dir"
    dx bundle --profile local --package-types macos --out-dir "$out_dir"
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
install:
    #!/usr/bin/env bash
    set -euo pipefail
    dx build --profile local
    app="${CARGO_TARGET_DIR:-target}/dx/tocca/release/linux/app"
    prefix="${TOCCA_INSTALL_DIR:-$HOME/.local}"
    # Match the case of Dioxus's compiled product name.
    install -d "$prefix/lib/Tocca/assets"
    cp -R "$app/assets/." "$prefix/lib/Tocca/assets/"
    install -Dm755 "$app/tocca" "$prefix/bin/tocca"
    echo "Installed $prefix/bin/tocca"

# Git Bash would rewrite `/S` (silent) to a path.
# Package the release app and run its installer
[windows]
[group("build")]
install: package
    MSYS2_ARG_CONV_EXCL='*' {{ package_dir }}/tocca-windows-x64-setup.exe /S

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

# The `[package]` version in Cargo.toml; release.yml reads it the same way
package_version := `awk -F'"' '/^\[/ { in_package = ($0 == "[package]") } in_package && /^version *= *"/ { print $2; exit }' Cargo.toml`

# Regenerate CHANGELOG.md; pass --tag vX.Y.Z to name unreleased changes
[group("release")]
changelog *ARGS:
    git cliff --output CHANGELOG.md {{ ARGS }}

# Run on a branch from main, then merge the pull request and run `just release`.
# Set the version in Cargo.toml and Cargo.lock and add it to CHANGELOG.md
[group("release")]
bump VERSION:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ ! {{ quote(VERSION) }} =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
        echo "VERSION must look like 1.2.3, without a leading v" >&2
        exit 1
    fi
    git fetch --quiet origin --tags
    if git rev-parse --quiet --verify "refs/tags/v{{ VERSION }}" >/dev/null; then
        echo "v{{ VERSION }} is already released" >&2
        exit 1
    fi
    perl -0777 -pi -e 's/^(\[package\]\n(?:(?!\[).*\n)*?version = ")[^"]*"/${1}{{ VERSION }}"/m' Cargo.toml
    if [[ "$(just --evaluate package_version)" != {{ quote(VERSION) }} ]]; then
        echo "Could not set the [package] version in Cargo.toml" >&2
        exit 1
    fi
    cargo update --workspace --offline --quiet
    just changelog --tag v{{ VERSION }}

# The tag starts the release workflow, which publishes the notes from git-cliff.
# Tag main at the version in Cargo.toml and push the tag
[group("release")]
release:
    #!/usr/bin/env bash
    set -euo pipefail
    version={{ quote(package_version) }}
    if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
        echo "Cargo.toml has no [package] version like 1.2.3" >&2
        exit 1
    fi
    tag="v$version"
    git fetch --quiet origin main --tags
    if [[ "$(git rev-parse HEAD)" != "$(git rev-parse origin/main)" ]]; then
        echo "Check out the latest main before releasing" >&2
        exit 1
    fi
    if [[ -n "$(git status --porcelain)" ]]; then
        echo "Commit or remove local changes before releasing" >&2
        exit 1
    fi
    if git rev-parse --quiet --verify "refs/tags/$tag" >/dev/null; then
        echo "$tag already exists; run \`just bump\` with a new version first" >&2
        exit 1
    fi
    git tag --annotate "$tag" --message "tocca $version"
    git push origin "$tag"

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
