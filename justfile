# The tsc oracle the tests use: the lockfile-pinned TypeScript that `pnpm install` puts here.
export FIRKIN_TSC_BIN := justfile_directory() / "packages/firkin/node_modules/.bin/tsc"

# moonrepo became titon and its ghcr.io/moonrepo plugin images are gone; fetch the same plugin versions from GitHub
# releases, as https://titon.dev/blog/titon-github-rename advises, until a moon release defaults to the new registry.
export MOON_PLUGINS_USE_URL_DIST := "true"
export PROTO_PLUGINS_USE_URL_DIST := "true"

# List available commands
default:
    @just --list

# Install the cargo tools the recipes below use
install-tools:
    cargo install cargo-nextest cargo-llvm-cov cargo-machete cargo-mutants cargo-deny typos-cli zizmor --locked
    rustup component add llvm-tools-preview

# Install the pinned toolchain and the moon-managed git hooks
setup:
    proto install
    pnpm install --frozen-lockfile
    moon sync vcs-hooks

# Build the workspace. One `cargo --workspace` invocation, not `moon run :build`: per-crate cargo processes all
# contend for the same target/ lock and serialize.
build:
    cargo build --workspace --locked

build-release:
    cargo build --workspace --release --locked

# Run tests with nextest, plus doctests, which nextest does not run. The default-features pass catches code that only
# builds because --all-features turned something on.
test:
    cargo nextest run --workspace --all-features --locked --no-tests=pass
    cargo nextest run --workspace --locked --no-tests=pass
    cargo test --doc --workspace --all-features --locked

# Line coverage; fails below the threshold, which this default owns
coverage threshold="90":
    #!/usr/bin/env bash
    set -euo pipefail
    cargo llvm-cov nextest --workspace --all-features --locked --no-tests=pass --lcov --output-path lcov.info
    cargo llvm-cov report --summary-only --fail-under-lines "{{ threshold }}"

# Coverage report, opened in the browser
coverage-html:
    cargo llvm-cov nextest --workspace --all-features --locked --html --open

# Format check, clippy with and without default features, and typos, the same as CI's lint job
lint: typos file-size
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
    cargo clippy --workspace --all-targets --no-default-features --locked -- -D warnings
    # --all-targets pulls in the dev-dependency that enables `internals`; lint the shipped crate-private build too
    cargo clippy --workspace --lib --bins --locked -- -D warnings
    cargo clippy --workspace --lib --bins --no-default-features --locked -- -D warnings

# Fail when a non-test Rust source file passes 600 lines; split it by responsibility
file-size:
    #!/usr/bin/env bash
    set -euo pipefail
    over=$(find crates/*/src -name '*.rs' ! -name tests.rs -exec wc -l {} + | awk '$2 != "total" && $1 > 600')
    if [ -n "$over" ]; then echo "non-test source files over 600 lines:"; echo "$over"; exit 1; fi

# Clippy on the crates moon reports as affected, in one cargo invocation
lint-affected:
    #!/usr/bin/env bash
    set -euo pipefail
    projects=$(moon query projects --affected --language rust | jq -r '.projects[].id')
    if [ -z "$projects" ]; then exit 0; fi
    args=()
    for p in $projects; do args+=(-p "$p"); done
    cargo clippy "${args[@]}" --all-targets --all-features --locked -- -D warnings

fmt:
    cargo fmt --all

# The workspace on the `rust-version` in Cargo.toml
msrv:
    cargo +$(sed -n 's/^rust-version = "\(.*\)"/\1/p' Cargo.toml) check --workspace --all-targets --all-features --locked

# npm package: packaging invariants, then typecheck, build and plugin tests through moon
test-ts:
    node scripts/check-packaging.mjs
    moon run firkin-npm:typecheck firkin-npm:test

# Native addon against the built package: NAPI and bundler E2E, then a clean tarball install
test-napi:
    #!/usr/bin/env bash
    set -euo pipefail
    moon run firkin-npm:build
    lib="target/release/libfirkin_napi.$([ "$(uname -s)" = Darwin ] && echo dylib || echo so)"
    # A second addon with the test-only `panic-trigger` entry points, built first so the shipped one is built last.
    cargo build --release --locked -p firkin-napi --features panic-trigger
    panic_addon="$(mktemp -d)/firkin_napi.node"
    cp "$lib" "$panic_addon"
    cargo build --release --locked -p orin-firkin -p firkin-napi
    addon="$(mktemp -d)/firkin_napi.node"
    cp "$lib" "$addon"
    export FIRKIN_NATIVE_ADDON="$addon" FIRKIN_PANIC_ADDON="$panic_addon" FIRKIN_REQUIRE_NATIVE=1
    # The pack-install E2E runs node and pnpm in temp dirs, outside .prototools; pin them to the repo's versions.
    export PROTO_NODE_VERSION="$(node --version | tr -d v)" PROTO_PNPM_VERSION="$(pnpm --version)"
    node --test packages/firkin/test/native-e2e.test.mjs
    FIRKIN_TEST_DIST=1 node --test packages/firkin/test/bundlers-e2e.test.mjs
    node scripts/test-pack-install.mjs --addon "$addon" --bin target/release/firkin

# Documentation build, with warnings (including broken intra-doc links) as errors
doc-check:
    RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --all-features --locked
    RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --locked

# Licenses, advisories, bans and sources
deny:
    cargo deny check

# Unused dependencies
machete:
    cargo machete

typos:
    typos

# Callisto config, package discovery and pending changesets; the same gate as CI's Changesets job
changesets:
    callisto status --check --strict
    callisto release --dry-run --format text
    callisto version --dry-run --diff --format text

# Record a pending change for the next release, e.g. `just changeset minor "Add the search command"`
changeset bump summary:
    callisto add --package cargo/orin-firkin:{{ bump }} --summary "{{ summary }}"

# Workflow audit for permission, credential and supply-chain issues
zizmor:
    zizmor --offline --strict-collection .

# Fails when a duplicated fact disagrees with its owner, e.g. the Callisto pin in the workflows against .prototools
check-drift:
    scripts/check-drift.sh

# Checks a published release is complete and usable, e.g. `just verify-release 0.4.0`. Needs network and gh.
verify-release version:
    scripts/verify-release.sh {{ version }}

# Mutation testing. Slow, so on demand only, not part of `just ci`.
mutants:
    cargo mutants --workspace

# Generate barrels for pinned public libraries and type-check them; report only. Needs network. On demand only, not
# part of `just ci`. Pass library names to run a subset, e.g. `just corpus remeda`.
corpus *libraries:
    cargo build --release --locked -p orin-firkin --bin firkin
    node scripts/corpus.mjs {{ libraries }}

# Criterion benchmarks across the workspace.
bench:
    cargo bench --workspace --locked

# Public API SemVer check against the last published version, allowing the bump the pending changesets declare
check-api:
    #!/usr/bin/env bash
    set -euo pipefail
    pkg=$(callisto --format json status | jq -ec '.packages[] | select(.package == "cargo/orin-firkin")')
    baseline=$(jq -er '.lastReleasedVersion' <<<"$pkg")
    current=$(jq -er '.currentVersion' <<<"$pkg")
    bump=$(jq -r '.pendingSeverity // "none"' <<<"$pkg")
    # cargo-semver-checks reads --release-type with 1.x meaning: below 1.0 a minor bump may break, a patch may add API.
    # No pending changeset allows a patch, unless Cargo.toml is already bumped (the release PR): then the version decides.
    case "$baseline:$bump" in
        0.*:minor | *:major) type=major ;;
        0.*:patch | *:minor) type=minor ;;
        *:patch) type=patch ;;
        *:none) if [ "$current" = "$baseline" ]; then type=patch; else type=; fi ;;
        *) echo "check-api: unknown pending severity '$bump'" >&2; exit 1 ;;
    esac
    args=(--package orin-firkin --baseline-version "$baseline" ${type:+--release-type "$type"})
    echo "check-api: orin-firkin $current against published $baseline, changesets: $bump, release type: ${type:-from version}"
    cargo semver-checks check-release "${args[@]}"

clean:
    moon clean 2>/dev/null || true
    cargo clean

# Run by the moon-managed pre-commit hook
pre-commit:
    cargo fmt --all --check
    typos

# Run by the moon-managed pre-push hook
pre-push: pre-commit lint-affected

# Everything the CI jobs run
ci: lint check-api test msrv test-ts test-napi doc-check deny machete typos zizmor check-drift changesets coverage
