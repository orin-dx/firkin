# 10. Implementation plan

Order of work, milestone status, and acceptance criteria. Milestones M0 through M7 are implemented for v0.1; items explicitly deferred past v0.1 (`follow = "workspace"` and `firkin.toml` `extends`) are marked below. M8 through M10 come from the performance and model review of 2026-12-30 ([11](11-research-and-decisions.md#performance-and-model-review-2026-12-30)).

## Milestone summary

| Milestone | Scope | Status |
| --- | --- | --- |
| M0 | Workspace scaffold, spikes, ADRs 0001–0003, brand assets, `firkin` and `frk` bin targets | Done |
| M1 | Baseline parity: scanner, analyzer, `ParseCache`, generator, atomic writer, OXC verify, CLI, michi output | Done |
| M2 | `oxc_resolver` tsconfig loader, `globset` file set, `stripInternal`, `paths`, `firkin.toml`, `firkin schema`, `firkin explain` | Done |
| M3 | Specifier extension auto-detection (`tsc` oracle verified), Level 1 & 1b cycle diagnostics, silent-drop diagnostics | Done |
| M4 | `crates/firkin-napi` bindings (`generate`, `verify`, `explain`, `clearCache`), `@orin-dx/firkin` Vite/Rolldown plugins, native bin launcher | Done |
| M5 | Callisto release wiring, 4-target native archives + platform npm packages (`packages/firkin/npm/*`), proto plugin, release verification | Done |
| M6 | Monorepo discovery (`.moon/workspace.yml`, `pnpm-workspace.yaml`, `package.json#workspaces`), shared `Session`, `--workspace`, collision check, `entries = "package-json"` | Done (`follow = "workspace"` added later, [ADR 0007](../adr/0007-follow-star-re-exports-into-workspace-packages.md)) |
| M7 | `firkin watch`, `firkin init`, mutation testing pass, real bundler E2E, tarball install verification | Done (`firkin.toml` `extends` deferred past v0.1) |
| M8 | Module split; crash, write containment and config fixes; I/O and resolver speed | Done |
| M9 | Module facts with binding identity ([ADR 0005](../adr/0005-module-facts-with-binding-identity.md), Proposed) | Done |
| M10 | Async NAPI and input-driven plugins; typed diagnostic codes and a narrow public API; supply chain | Done (`NPM_TOKEN` stays until the owner adds the npm trusted publisher) |

## Rules for every lane

- Read [`AGENTS.md`](../../AGENTS.md) first. Its non-negotiables apply to every change.
- Edit only the files your lane owns. If another file must change, stop and say which and why.
- One `cargo` command at a time per checkout; parallel cargo processes serialize on the `target/` lock. Use your own `CARGO_TARGET_DIR` when lanes share a machine.
- A milestone is done when its acceptance list passes and `just ci` passes. Report what was not verified.
- Modules are declared in `lib.rs` when implemented, and a dependency is added to a crate only when code uses it. A module is `pub` only when it is part of the consumer API.

## Milestone 0: scaffold and spikes (Done)

Owner: lead.

| Spike | Question | Output |
| --- | --- | --- |
| 0.1 | What does `oxc_resolver` expose for tsconfig `include`, `exclude`, `files` through `extends`? | Amendment to ADR 0001 choosing one of the three outcomes in [03](03-tsconfig.md#using-oxc_resolver) |
| 0.2 | Exact OXC `ModuleRecord` field names and import/export entry types at the pinned OXC version; how `import type` and `export type` are marked; where `requested_modules` lives | A short note in `docs/architecture/oxc-module-record.md` with the field list and one parse-and-dump test |
| 0.3 | What does `michi-core`'s NAPI support provide for panic containment and error flattening? | Decision to use it, or a gap list |
| 0.4 | Does the `ignore` crate's override engine match TypeScript glob semantics for `include`/`exclude`? | A table of differing cases, tested against `tsc --listFilesOnly` |
| 0.5 | Registry check done 2026-12-25 (crates.io name taken, see [11](11-research-and-decisions.md#naming-log)). Remaining: USPTO search, confirm the `@orin-dx` npm scope, check `orin-dx/firkin` on GitHub | Result recorded in [11](11-research-and-decisions.md#naming-log) |

Acceptance: ADRs 0001 to 0003 reviewed; spikes written up; `just lint` and `just test` pass on the empty workspace.

Scaffold items that must land in M0, found in the 2026-12-25 review:

- `crates/firkin/Cargo.toml` gets `[features] default = ["cli"]`, `cli = []`, and two `[[bin]]` targets, `firkin` and `frk`, both with `required-features = ["cli"]`. The release workflow builds `--package orin-firkin` and archives every binary target, so without a bin target the release job fails with "builds no binary target".
- `Cargo.lock` is committed (CI uses `--locked`). Regenerate it whenever a crate adds a dependency.
- Brand assets: the Orin DX brand library (`orin-dx-site/brand`) has the firkin marks in `tools/` but no hero image, social card or repo description. Add firkin to `REPOS` in `source/scripts/github/readme_hero.py` and `github_assets.py` and to `github/about/plan.py`, run them, copy `hero-dark.png` and `hero-light.png` into `assets/brand/` here, and put the hero block from the sibling READMEs at the top of `README.md`. Upload the social card by hand (repo Settings, General, Social preview).
- Update the stale "planned, no code" page for firkin in the `pages` repo (`docs/research/tools/firkin.md`) once the repo exists.

## M1: baseline parity (Done)

Goal: everything in [02](02-baseline-behavior.md), plus the CLI, with no tsconfig reading yet (tsconfig is faked by a plain `exclude` list).

| Lane | Owns | Deliverable |
| --- | --- | --- |
| A: core types and errors | `crates/firkin/src/{types,error,file_io}.rs` | `FirkinError`, `FileIoError`, `Diagnostic`, results, `RelativePath`. No `Serialize` on core types |
| B: scanner | `src/scanner/` | Depth modes, default floor, deny directories, diagnostics |
| C: analyzer and cache | `src/analyzer/` | Module-record classification, `@internal`, star following, cache |
| D: generator, writer, verify | `src/{generator,writer,verify}.rs` | Dedupe, formats, atomic write, OXC-based verify |
| E: config and peers | `src/config/` | Entries, skip, peer boundaries with path-rooted exclusion |
| F: CLI and output | `src/{cli,output}/` | `generate`, `verify`, michi sections, text/json/toon |
| G: fixtures and properties | `fixtures/`, `tests/` | Parity fixtures, properties 1 to 14 |

Lanes B, C, D, E are independent behind the types from lane A. F needs the pipeline from B to E.

Acceptance:
- Every parity fixture matches its golden byte for byte.
- Properties 1 to 14 pass.
- `firkin generate` and `firkin verify` work on all fixtures with documented exit codes.
- `cargo bench` full_pipeline recorded as the new baseline.

## M2: tsconfig (Done)

Depends on spike 0.1 and 0.4.

| Deliverable | Notes |
| --- | --- |
| tsconfig loader, one function | Per ADR 0001 and the spike outcome |
| File-set computation | [03](03-tsconfig.md#file-set), oracle `tsc --listFilesOnly` |
| `@internal` default | [03](03-tsconfig.md#stripinternal) |
| `paths` and `baseUrl` through `oxc_resolver` | For star re-exports |
| `firkin explain` | Config provenance and per-file answers |
| `firkin.toml` loading and `firkin schema` | [06](06-config.md) |
| tsconfig fixtures | [09](09-testing.md#new-fixtures), the first nine |

Acceptance: file sets equal `tsc --listFilesOnly` on every tsconfig fixture; `explain` prints the source of each value.

## M3: specifiers and cycles (Done)

| Deliverable | Notes |
| --- | --- |
| `specifier_extension` auto-detection | Table in [03](03-tsconfig.md#specifier-extensions); `nodenext-*` and `bundler-resolution` fixtures pass `tsc --noEmit` |
| Level 1 cycle diagnostics | Call stack in the analyzer |
| Level 1b barrel self-import | Resolved import list per file |
| Silent-drop fixes | [04](04-cycles-and-diagnostics.md#silent-drops-to-fix) |
| `cycles` severity setting | Exit code 1 on `error` |

Acceptance: cycle fixtures agree with `oxlint import/no-cycle` where it flags; every silent drop in the table has a fixture asserting its diagnostic.

## M4: NAPI and plugins (Done)

Depends on M1 (M3 optional for the first cut).

Owner lanes: `crates/firkin-napi` (Rust), `packages/firkin` (TypeScript).

Acceptance: boundary tests in [09](09-testing.md#boundary-e2e-and-packaging-tests-napi-and-plugins); a Vite lib build and a Rolldown build generate a barrel on first build and on save; the `firkin` bin shim returns the same exit codes as the Rust CLI.

## M5: release wiring (Done)

`callisto.toml` packages for the crate and the npm packages; release workflow producing the four platform archives and the `.node` addons; proto plugin; `.sha256` assets. Depends on M4.

Acceptance: a dry-run release (`callisto release --dry-run`) lists every package; `just verify-release` passes against a pre-release.

## M6: monorepo (Done; `follow = "workspace"` added later)

Depends on M2 and M4.

| Deliverable | Notes |
| --- | --- |
| Workspace discovery | [05](05-monorepo.md#workspace-discovery) |
| Shared cache and resolver across projects | |
| `--workspace` for `generate`, `verify`, `explain` | |
| `workspace.output-collision` check | |
| `follow = "workspace"` | Deferred past v0.1; shipped with [ADR 0007](../adr/0007-follow-star-re-exports-into-workspace-packages.md) (Proposed) |
| `entries = "package-json"` | Shipped; default when `package.json` has `exports` ([ADR 0004](../adr/0004-barrels-follow-declared-export-intent.md)) |
| `monorepo-moon` fixture and `workspace_verify_50_projects` bench | |
| Documented moon task file | [05](05-monorepo.md#moon-tasks) |

Acceptance: a 3-project fixture runs in one process with a shared cache (observable in a debug counter); output order is independent of walk order and thread count.

## M7: watch, init, polish (Done)

`firkin watch`, `firkin init`, `exclude_regex` dropped in favor of globs, `tsc` CI oracle, real Vite/Rolldown E2E and clean tarball install tests, and mutation testing pass. The SemVer API check (`just check-api`) checks each PR against the last published release and its pending changeset bump.

## How M8 to M10 run

Agents run every item; no step waits on a person except the ones listed under "Owner actions". Each item is one pull request from one agent, briefed with the template below.

- **Each fix lands with the test for its behavior.** The repros in [11](11-research-and-decisions.md#performance-and-model-review-2026-12-30) are already written as fixtures in [09](09-testing.md#new-fixtures); the agent encodes them with the fix. No separate step that shows the test failing first: `cargo mutants` on the changed modules is the check that tests catch faults.
- **Gates are mechanical:** `just ci` green locally by exit code before the push, CI green on the PR, Entire findings fixed or dismissed with a reason. A changeset when users see the change.
- **Speed claims need numbers:** CPU time (user plus system) or instruction counts before and after on the workloads in [09](09-testing.md#benchmarks), recorded in `docs/benchmarks.md`. Wall-clock medians are too noisy on a loaded machine to carry a claim. Barrels stay byte-identical on those workloads unless the item says otherwise.
- **Model work also runs** `cargo mutants` on the changed modules and the corpus (`just corpus`); a corpus barrel that changes is explained in the PR.
- **Docs move with the code.** The spec already describes the target. Each item updates the docs that describe today's code (listed per item), so `README.md`, `ARCHITECTURE.md` and rustdoc never run ahead of the code or lag behind it.
- **Parallel lanes own disjoint files.** After M8.0 each module is split, so lanes rarely touch the same file. A lane that must edit another lane's file says so in its PR.

Owner actions: confirm ADR 0005 (building to it does not wait; the PRs say it is Proposed), approve PR gates, add the npm trusted publisher (M10.3).

## M8: correctness, containment and speed (Done)

M8.0 lands first; M8.1 to M8.4 then run in parallel.

| Item | Owns | Build | Done when |
| --- | --- | --- | --- |
| M8.0 Module split | Every non-test `.rs` file over 600 lines (today `analyzer`, `config`, `tsconfig`, `output`, `session`, `watch`, `scanner`, `cli`, `types` and `firkin-napi/src/lib.rs`), plus `.clippy.toml`, `justfile`, `AGENTS.md` | Move code into submodules by responsibility, for example `analyzer/{parse,facts,classify,resolve,graph,cache}.rs`, `config/{toml,package_json,settings,entries}.rs`, `tsconfig/{load,file_set,specifier}.rs`, `output/{text,json,toon}.rs`, with one `tests.rs` per parent module. `file_io` is not split here: M8.2 adds `file_io/write.rs` and M8.3 adds `file_io/read.rs`, since those lanes edit those paths. Pure move: no behavior change, `pub(crate)` everywhere but `lib.rs`'s existing exports. `too-many-lines-threshold` 150 to 100; a `just lint` check fails on a non-test `.rs` file over 600 lines | All tests and snapshots pass unchanged; no non-test file over 600 lines; `AGENTS.md` states both limits |
| M8.1 Star walk and `extends` depth | `analyzer/graph.rs`, `tsconfig/load.rs`, `session/` (thread stack only) | Iterative star walk with an explicit stack and a memo per analyze pass (one entry barrel); child parses go through the cache, so a workspace plan parses a file at most once per project that reaches it. `extends` deeper than 64 is `firkin::tsconfig::extends_depth`, found by a depth pre-walk that reads the `extends` configs a second time outside `resolve_tsconfig`, because `oxc_resolver` recurses into `extends` with no depth hook (a tension with ADR 0001). `references` chain depth stays unbounded inside `oxc_resolver`: a known gap. Planning runs on threads with a 16 MiB stack, so a pathological OXC parse also cannot abort: optimized OXC uses about 0.5 KiB per nesting level, so 8 MiB overflowed at 20,000 nested parentheses and 16 MiB handled 24,000. Debug builds use about 4.5 KiB per level | Fixtures `star-chain-deep`, `tsconfig-extends-too-deep`; invariant 20; `star_chain_500` bench before and after. Docs: `ARCHITECTURE.md` analyzer and tsconfig rows |
| M8.2 Write containment | `file_io/write.rs`, `workspace/`, `config/entries.rs` | Before any directory is created, the deepest existing ancestor of the target, canonicalized, must be under the canonical project root in every mode (never the workspace root), else `firkin::config::entry_escape` naming the resolved target; collisions by the whole case-folded canonical path, within and across projects, so case-only differences collide on Linux too (`firkin::workspace::output_collision`, exit code 1); empty-plan guard `firkin::write::empty_barrel`; `sync_all` before rename; umask-respecting mode | Fixtures `symlinked-src`, `case-collision`, `files-only-tsconfig`. Docs: `ARCHITECTURE.md` write and collision lines, `workspace/mod.rs` rustdoc |
| M8.3 Resolver and I/O | `analyzer/resolve.rs`, `file_io/read.rs` | Do not clear the resolver cache when a bare or builtin specifier misses; keep the clear on a relative or alias miss, and on a cached tsconfig hit, because together they are what makes a new file behind a `paths` alias visible. Normalize resolved paths lexically (the resolver already returns symlink-resolved paths) instead of calling `realpath`. Read each file with one read into a buffer sized from the metadata already taken. Spike on `d52c543`: `single_10k` 112.8 to 95.2 ms, `single_10k_builtins` 415.8 to 99.1 ms, es-toolkit 34.9 to 24.5 ms, output byte-identical | The same three workloads measured before and after as CPU time or instructions, since wall clock is too noisy on a loaded machine; barrels byte-identical on those workloads and the corpus; `persistent_session_invalidates_parse_cache_on_tsconfig_paths_edit_and_new_aliased_target` still passes. Docs: `docs/benchmarks.md` (including how the three workloads run, which it lacked), `README.md` performance table, `ARCHITECTURE.md` resolver row |
| M8.4 Config honesty | `config/` (except `entries.rs` validation of output paths) | `firkin::config::unknown_entry` for a `skip` name or `[entry.<name>]` table that names no entry; lists replace (`skip` stops unioning); provenance for the tsconfig path and `enabled` in `explain` | Fixture `unknown-entry-name`; config unit tests for list replacement and provenance. Docs: `ARCHITECTURE.md` list rule, `docs/guide.md` config section |

## M9: module facts with binding identity (Done)

Builds [ADR 0005](../adr/0005-module-facts-with-binding-identity.md). Items run in order; each leaves `main` releasable.

| Item | Build | Done when |
| --- | --- | --- |
| M9.1 Facts and policy | Cache policy-free facts keyed by `(path, tsconfig)`; apply own barrel, `@internal`, `omit` and convention excludes as a counted filter; prune entries the last plan did not read; early cutoff when re-parsed facts are unchanged | Invariant 17 (session equivalence) as a `proptest`; the C2 repro as a pipeline test and a NAPI test; churn test shows no growth after renames |
| M9.2 Bindings | Resolve exports to `(declaring file, local name)` with ECMA-262 star semantics; dedupe by binding; drop the path-shape duplicate heuristic | Fixture `type-reexport-identity` with the `tsc` oracle under `isolatedModules`; corpus duplicates explained; `#21` rebased to use binding equality instead of its origin pass |
| M9.3 Inputs, peers, verify | `EntryPlan.inputs`; watch decides relevance from inputs; peer barrels from their plans, entries planned in dependency order; verify compares planned names instead of parsing generated text | Invariants 18 and 19; fixture `peer-barrels-converge`; the C3 repro as a watch test. Docs: `ARCHITECTURE.md` pipeline diagram, cache, plan and watch sections; spec 02 needs no change |

## M10: integrations and hygiene (Done)

Runs in parallel after M9.3.

| Item | Owns | Build | Done when |
| --- | --- | --- | --- |
| M10.1 NAPI and plugins | `crates/firkin-napi/`, `packages/firkin/src/` | `generateAsync` on the libuv pool with panic containment; results carry `inputs`; targets through the CLI's resolution function; plugins use inputs and coalesce runs; delete `territory.ts` | Plugin tests for input relevance and coalescing (a burst of 500 events runs at most two generates); `just test-napi` and the Vite and Rolldown E2E green. Docs: `packages/firkin/README.md`, `ARCHITECTURE.md` plugin section |
| M10.2 API hygiene | `types/`, `report/`, `lib.rs`, every diagnostic call site | `DiagnosticCode` enum with the dotted wire form; `lib.rs` exports only the consumer API, the rest `pub(crate)` | Wire output unchanged (snapshot); a test that every code in [04](04-cycles-and-diagnostics.md#implemented-diagnostic-catalog) round-trips; minor-bump changeset naming the narrowed API |
| M10.3 Supply chain | `.github/workflows/` | Build attestations for the `.node` addons as well as the CLI archives; npm trusted publishing instead of `NPM_TOKEN`; a dependency audit job for the JS lockfile | Release dry run passes; `NPM_TOKEN` removed from the workflow after the owner adds the trusted publisher |

Not planned, revisit on evidence: a test-time import rewrite for Vitest (unblocked by M9.2), a `sideEffects: false` hint, bulk directory stats (`getattrlistbulk`, `statx`) if the M8.3 profile shows `stat` on top, bounding concurrent `open` calls (kernel `open` is 59% of CPU after M8.3, which looks like name-cache contention at 18 threads), and an opt-in persisted index (own ADR; `PRINCIPLES.md` rules it out today).

## Brief template for a sister agent

```
Lane: <letter and name>           Milestone: <M#>
Owns: <paths>                      Do not edit: everything else
Read first: AGENTS.md, docs/spec/<files>, docs/adr/<numbers>
Build: <what, in this lane's own words>
Done when: <acceptance list copied from this file>
Cap: <tool-call cap>
Report: branch, head SHA, what passed (exit codes), "Not verified:" list. At most 120 words.
```

## Dependency order

```
M0 -> M1 -> M2 -> M3
        \-> M4 -> M5
M2 + M4 -> M6 -> M7
M7 -> M8.0 -> {M8.1, M8.2, M8.3, M8.4} -> M9.1 -> M9.2 -> M9.3 -> {M10.1, M10.2, M10.3}
```
