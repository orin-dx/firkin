# 10. Implementation plan

Order of work, milestone status, and acceptance criteria. Milestones M0 through M7 are implemented for v0.1; items explicitly deferred past v0.1 (`follow = "workspace"` and `firkin.toml` `extends`) are marked below.

## Milestone summary

| Milestone | Scope | Status |
| --- | --- | --- |
| M0 | Workspace scaffold, spikes, ADRs 0001–0003, brand assets, `firkin` and `frk` bin targets | Done |
| M1 | Baseline parity: scanner, analyzer, `ParseCache`, generator, atomic writer, OXC verify, CLI, michi output | Done |
| M2 | `oxc_resolver` tsconfig loader, `globset` file set, `stripInternal`, `paths`, `firkin.toml`, `firkin schema`, `firkin explain` | Done |
| M3 | Specifier extension auto-detection (`tsc` oracle verified), Level 1 & 1b cycle diagnostics, silent-drop diagnostics | Done |
| M4 | `crates/firkin-napi` bindings (`generate`, `verify`, `explain`, `clearCache`), `@orin-dx/firkin` Vite/Rolldown plugins, native bin launcher | Done |
| M5 | Callisto release wiring, 4-target native archives + platform npm packages (`packages/firkin/npm/*`), proto plugin, release verification | Done |
| M6 | Monorepo discovery (`.moon/workspace.yml`, `pnpm-workspace.yaml`, `package.json#workspaces`), shared `Session`, `--workspace`, collision check, `entries = "package-json"` | Done (`follow = "workspace"` deferred past v0.1) |
| M7 | `firkin watch`, `firkin init`, mutation testing pass, real bundler E2E, tarball install verification | Done (`firkin.toml` `extends` deferred past v0.1) |

## Rules for every lane

- Read [`AGENTS.md`](../../AGENTS.md) first. Its non-negotiables apply to every change.
- Edit only the files your lane owns. If another file must change, stop and say which and why.
- One `cargo` command at a time per checkout; parallel cargo processes serialize on the `target/` lock. Use your own `CARGO_TARGET_DIR` when lanes share a machine.
- A milestone is done when its acceptance list passes and `just ci` passes. Report what was not verified.
- Modules are declared in `lib.rs` when implemented, and a dependency is added to a crate only when code uses it.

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

## M6: monorepo (Done; `follow = "workspace"` deferred past v0.1)

Depends on M2 and M4.

| Deliverable | Notes |
| --- | --- |
| Workspace discovery | [05](05-monorepo.md#workspace-discovery) |
| Shared cache and resolver across projects | |
| `--workspace` for `generate`, `verify`, `explain` | |
| `workspace.output-collision` check | |
| `follow = "workspace"` | Deferred past v0.1 |
| `entries = "package-json"` | Shipped; default when `package.json` has `exports` ([ADR 0004](../adr/0004-barrels-follow-declared-export-intent.md)) |
| `monorepo-moon` fixture and `workspace_verify_50_projects` bench | |
| Documented moon task file | [05](05-monorepo.md#moon-tasks) |

Acceptance: a 3-project fixture runs in one process with a shared cache (observable in a debug counter); output order is independent of walk order and thread count.

## M7: watch, init, polish (Done)

`firkin watch`, `firkin init`, `exclude_regex` dropped in favor of globs, `tsc` CI oracle, real Vite/Rolldown E2E and clean tarball install tests, and mutation testing pass. SemVer API check activates after the first published release.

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
```
