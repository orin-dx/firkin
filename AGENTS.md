# firkin

tsconfig-aware, monorepo-aware TypeScript barrel file generator in Rust (OXC), for humans and coding agents. Part of [Orin DX](https://orin-dx.com) (github.com/orin-dx). Agent-facing output goes through [michi](https://github.com/orin-dx/michi) (`michi-core` on crates.io); don't hand-roll TOON lists, structured errors or hints that michi provides.

Vendor-neutral guidance. [CLAUDE.md](CLAUDE.md) adds Claude Code specifics.

## Read first

1. [`docs/spec/README.md`](docs/spec/README.md): which spec file covers what. The spec is the build source; no earlier tool's code is.
2. [`docs/spec/10-implementation-plan.md`](docs/spec/10-implementation-plan.md): milestones, lanes, acceptance.
3. [`docs/adr/README.md`](docs/adr/README.md) and [`docs/spec/11-research-and-decisions.md`](docs/spec/11-research-and-decisions.md): decisions already made. If something looks inconsistent, check here before "fixing" it.
4. [PRINCIPLES.md](PRINCIPLES.md): non-goals. No per-directory barrel mode, no whole-package import graph, no script config.

## Commands

```bash
just setup      # .prototools toolchain, pnpm install, moon git hooks
just ci         # everything CI runs, job for job
just test       # nextest + doctests
just test-ts    # npm package: typecheck, build, plugin tests (via moon)
just test-napi  # native addon, bundler and clean-install E2E
just lint       # fmt check + clippy, all features and no default features
```

Run one cargo command at a time; parallel cargo processes serialize on the `target/` lock. Never `git checkout Cargo.lock`.

## Current state

Core Rust engine (`crates/firkin`), NAPI-RS bindings (`crates/firkin-napi`), and JS package + Vite/Rolldown plugins (`packages/firkin`) are implemented and verified against TypeScript 7.1.2 (`tsc --noEmit`, `--listFilesOnly`, `--showConfig`). `Cargo.lock` is checked in; keep it up to date when adding dependencies.

## Non-negotiables

Each rule ends with what holds it: `[lint]` the workspace lint table or CI, `[type]` the shape of the types, `[convention]` review only. Treat a `[convention]` rule as the most likely to have drifted and check it when you touch the area.

- No `unwrap()`/`expect()`/`panic!()`/`unreachable!()`/`unimplemented!()` outside `#[cfg(test)]`. `[lint]`
- One `thiserror` error enum, `FirkinError`. Compose failure modes with `#[from]`/`#[source]`; no `String`-message variant when a structured one is possible. File I/O failures are a structured `FileIoError`. `[convention]`
- Analyzers return fully owned data. No arena-borrowed OXC node or allocator lifetime in any analysis result. `[type]`
- `camino::Utf8Path`/`Utf8PathBuf` wherever a path appears, except where the path may not be UTF-8. `[convention]`
- `FxHashMap`/`FxHashSet` for internal hot-path maps; `BTreeMap` for anything serialized, because output order must be deterministic. `[convention]`
- Core result types are not `Serialize`; wire shapes live in the output layer. `[convention]`
- No caps or pre-rendered truncation strings in core. Counts only; the output layer renders the marker. `[convention]`
- Determinism: the same input gives byte-identical barrels and identically ordered diagnostics on any machine and any thread count. Sort before emitting; never depend on walk order. `[convention]`
- Nothing is skipped, dropped or defaulted without a count or a diagnostic. An unknown config value is an error, never a silent default. `[convention]`
- File writes are atomic (temp file in the same directory, then rename) and happen only when the LF-normalized content differs. `[convention]`
- Rust reads tsconfig, once, through one function ([ADR 0001](docs/adr/0001-rust-core-reads-tsconfig-through-oxc-resolver.md)). No second walker in JavaScript. `[convention]`
- Every NAPI entry point runs inside the panic-containment helper. `[convention]`
- `unsafe_code` is denied workspace-wide. `[lint]`

## Rust style

Skills in [`.agents/skills/`](.agents/skills/) hold the detail: `rust-style`, `rust-types`, `rustdoc`, `adr`.

- `pub(crate)` for implementation modules; `pub` only for the consumer API. `[convention]`
- No wildcard `_` arm on enums this crate owns; a compile error on a new variant is the point. `[convention]`
- Code never cites spec, criterion or plan IDs. Specs change; the code says what it guarantees in its own words, and tests name the behavior they prove. `[convention]`
- Unit tests live in `<module>/tests.rs` behind `#[cfg(test)] mod tests;`, never inline. Binary and public-API tests go in `crates/*/tests/`. `[convention]`
- Split modules by responsibility, one reason to change per file. Functions stay at or under 100 lines (clippy `too_many_lines`) and non-test source files at or under 600 (`just file-size`, part of `just lint`). `[lint]`

## Testing

- `cargo nextest` plus `cargo test --doc`. `insta` for snapshots: accept a change only after confirming the new output is correct, not just different.
- Assert content, not presence: `assert_eq!` on the exact value over `contains`/`is_some`.
- Sibling-path parity: a function that mirrors an already-tested one gets a test asserting the same contract.
- `tsc` is an oracle for tsconfig behavior and specifier correctness ([`docs/spec/09-testing.md`](docs/spec/09-testing.md)). A disagreement means the spec table is wrong until proven otherwise.
- CI gates line coverage; the threshold is the `coverage` recipe's default in the justfile.

## Plugins

Start work with `/wisp:work`, or a mode directly: `/wisp:explore`, `/wisp:spike`, `/wisp:fix`, `/wisp:build`, `/wisp:check`, `/wisp:ship`. State the tier, the brief and the evidence bar first; end with the evidence and a `Not verified:` list.

Packs: rust-house

Changesets follow the convention in `CONTRIBUTING.md` ("Writing a changeset").

Pull requests are opened by Entire from the branch's trail: push the branch and create or link its trail (`entire trail create`). Do not open the PR with `gh`.

## Fixing bugs

Look for structurally identical siblings and fix them in the same change. If one is deliberately left, say where and why.

A change is done when:

- CI has passed on the PR. Until it has run, say it is pending.
- Docs, comments, tests and dead code that described the old behavior are updated or removed.
- A regression test guards the change. Don't spend a step showing it fail first; `cargo mutants` on the changed modules shows the tests catch faults.
- Nothing is skipped, dropped or defaulted without a count or a message.
- Claims in the PR, docs and comments hold for the current code. Anything taken from another agent or an earlier run is rechecked or marked unverified.

## Facts a reviewer should know

- Supported platforms are macOS and Linux. There is no Windows target.
- The crate is pre-1.0: a minor bump may break the public API. The changeset's bump says which.
- A release happens when the Callisto release PR merges. `Cargo.toml` can be ahead of what is published.
- Designs in `docs/spec/` are plans unless the code has them. `README.md` describes what works today.
- ADRs marked `Proposed` have not been confirmed by the owner. Build to them, and say so in the PR.

When the spec itself is wrong, fix the spec file and add an entry to [`11-research-and-decisions.md`](docs/spec/11-research-and-decisions.md) explaining what was wrong and why the fix is right. A decision that departs from the spec with a credible alternative gets an ADR.

## Writing and commits

- Succinct: short sentences, bullets, tables. No backstory, hedging or filler. Banned words are in [`docs/adr/README.md`](docs/adr/README.md).
- Never hard-wrap Markdown, commit messages or PR descriptions.
- Comments explain only the non-obvious why, carry no history (the commit records it), and fill to 120 columns.
- Commits: Conventional Commits, imperative subject, at most one or two sentences of why. Skip the body when the subject says it all.

<!-- entire-agent:begin -->
Read .entire/agent-guide.md for this repository's workflow, source inspection, and verification guidance.
@.entire/agent-guide.md
<!-- entire-agent:end -->
