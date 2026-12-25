# 10. Implementation plan

Order of work, who owns which files, and when each milestone is done. Written for several agents working in parallel lanes.

## Rules for every lane

- Read [`AGENTS.md`](../../AGENTS.md) first. Its non-negotiables apply to every change.
- Edit only the files your lane owns. If another file must change, stop and say which and why.
- One `cargo` command at a time per checkout; parallel cargo processes serialize on the `target/` lock. Use your own `CARGO_TARGET_DIR` when lanes share a machine.
- A milestone is done when its acceptance list passes and `just ci` passes. Report what was not verified.
- Modules are declared in `lib.rs` when implemented, and a dependency is added to a crate only when code uses it.

## Milestone 0: scaffold and spikes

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

- `crates/firkin/Cargo.toml` gets `[features] default = ["cli"]`, `cli = []`, and two `[[bin]]` targets, `firkin` and `frk`, both with `required-features = ["cli"]`. The release workflow builds `--package firkin` and archives every binary target, so without a bin target the release job fails with "builds no binary target".
- `Cargo.lock` is committed (CI uses `--locked`). Regenerate it whenever a crate adds a dependency.
- Brand assets: the Orin DX brand library (`orin-dx-site/brand`) has the firkin marks in `tools/` but no hero image, social card or repo description. Add firkin to `REPOS` in `source/scripts/github/readme_hero.py` and `github_assets.py` and to `github/about/plan.py`, run them, copy `hero-dark.png` and `hero-light.png` into `assets/brand/` here, and put the hero block from the sibling READMEs at the top of `README.md`. Upload the social card by hand (repo Settings, General, Social preview).
- Update the stale "planned, no code" page for firkin in the `pages` repo (`docs/research/tools/firkin.md`) once the repo exists.

## M1: baseline parity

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

## M2: tsconfig

Depends on spike 0.1 and 0.4.

| Deliverable | Notes |
| --- | --- |
| tsconfig loader, one function | Per ADR 0001 and the spike outcome |
| File-set computation | [03](03-tsconfig.md#file-set), oracle `tsc --listFilesOnly` |
| `stripInternal` default | [03](03-tsconfig.md#stripinternal) |
| `paths` and `baseUrl` through `oxc_resolver` | For star re-exports |
| `firkin explain` | Config provenance and per-file answers |
| `firkin.toml` loading and `firkin schema` | [06](06-config.md) |
| tsconfig fixtures | [09](09-testing.md#new-fixtures), the first nine |

Acceptance: file sets equal `tsc --listFilesOnly` on every tsconfig fixture; `explain` prints the source of each value.

## M3: specifiers and cycles

| Deliverable | Notes |
| --- | --- |
| `specifier_extension` auto-detection | Table in [03](03-tsconfig.md#specifier-extensions); `nodenext-*` and `bundler-resolution` fixtures pass `tsc --noEmit` |
| Level 1 cycle diagnostics | Call stack in the analyzer |
| Level 1b barrel self-import | Resolved import list per file |
| Silent-drop fixes | [04](04-cycles-and-diagnostics.md#silent-drops-to-fix) |
| `cycles` severity setting | Exit code 1 on `error` |

Acceptance: cycle fixtures agree with `oxlint import/no-cycle` where it flags; every silent drop in the table has a fixture asserting its diagnostic.

## M4: NAPI and plugins

Depends on M1 (M3 optional for the first cut).

Owner lanes: `crates/firkin-napi` (Rust), `packages/firkin` (TypeScript).

Acceptance: boundary tests in [09](09-testing.md#boundary-tests-napi-and-plugins); a Vite lib build and a Rolldown build generate a barrel on first build and on save; the `firkin` bin shim returns the same exit codes as the Rust CLI.

## M5: release wiring

`callisto.toml` packages for the crate and the npm packages; release workflow producing the four platform archives and the `.node` addons; proto plugin; `.sha256` assets. Depends on M4.

Acceptance: a dry-run release (`callisto release --dry-run`) lists every package; `just verify-release` passes against a pre-release.

## M6: monorepo

Depends on M2 and M4.

| Deliverable | Notes |
| --- | --- |
| Workspace discovery | [05](05-monorepo.md#workspace-discovery) |
| Shared cache and resolver across projects | |
| `--workspace` for `generate`, `verify`, `explain` | |
| `workspace.output-collision` check | |
| `follow = "workspace"` | Needs spike 6.1: mapping `package.json` `exports` back to source files |
| `entries = "package-json"` | Needs the same spike |
| `monorepo-moon` fixture and `workspace_verify_50_projects` bench | |
| Documented moon task file | [05](05-monorepo.md#moon-tasks) |

Acceptance: a 3-project fixture runs in one process with a shared cache (observable in a debug counter); output order is independent of walk order and thread count.

## M7: watch, init, polish

`firkin watch`, `firkin init`, drop or keep `exclude_regex` (open question 4), SemVer check from the first release, mutation testing pass.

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
