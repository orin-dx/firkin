# 09. Testing

Stack follows the sibling repos: `cargo nextest` plus `cargo test --doc`, `insta` for snapshots, `proptest`, `rstest`, `tempfile`, Rust CLI/pipeline integration tests (`crates/firkin/tests/`), `node --test` for NAPI and bundler E2E tests (`packages/firkin/test/`), and `criterion` for benches. Line coverage gate: 90%, owned by the `coverage` recipe default in the `justfile`.

Rules (from `AGENTS.md`):

- Assert content, not presence: `assert_eq!` on the exact value.
- Unit tests live in `<module>/tests.rs` behind `#[cfg(test)] mod tests;`, never inline.
- A regression test guards every behavior change. No red-first step; `cargo mutants` on the changed modules checks that tests catch faults.
- A function that mirrors an already-tested one gets a test asserting the same contract (sibling-path parity).
- Accept an `insta` snapshot change only after confirming the new output is correct, not just different.

## Fixtures

Layout: `fixtures/<name>/src/**`, optional `entries.json` or `firkin.toml`, goldens under `expected/`. Golden comparison is byte exact. The parity fixtures are listed in [02](02-baseline-behavior.md#fixtures). A result outside `src/` fails loudly instead of falling back to a default golden.

### New fixtures

Implemented in Rust integration tests and fixtures. Each has a tsconfig that makes the behavior observable, and an expected `tsc --noEmit` pass.

| Fixture | Proves |
| --- | --- |
| `tsconfig-include-exclude` | `include`, `exclude` and `files` shape the file set; matches `tsc --listFilesOnly` |
| `tsconfig-extends-chain` | Relative `extends`, package-style `extends` from `node_modules`, array `extends`; later wins; paths resolve against the declaring config |
| `tsconfig-extends-replaces-lists` | An extending config's `include` replaces the base's |
| `tsconfig-configdir` | `${configDir}` resolves to the extending config's directory |
| `tsconfig-outdir-excluded` | `outDir` contents are never scanned |
| `strip-internal-default` | `@internal` is stripped with no firkin setting whatever tsconfig `stripInternal` says; `strip_internal = false` keeps it |
| `export-intent` | `package.json` `exports` entries by default, an implementation-module subpath left alone, `internal/` and `_` files left out, no lifted `export default`, one binding re-exported is not a duplicate, `omit` and its unmatched-name warning; `tsc --noEmit` passes |
| `nodenext-esm` | `moduleResolution: nodenext`, `type: module`: barrel writes `./button.js`, and `tsc --noEmit` passes |
| `nodenext-cjs` | Same config under `type: commonjs`: extensionless |
| `bundler-resolution` | Extensionless under `bundler` |
| `nodenext-directory-modules` | Directory module writes `./icons/payments/index.js` |
| `paths-alias-star` | `export * from "@/shared"` resolves through `paths` |
| `star-bare-specifier` | `export * from "pkg"` gives a `star.unresolved` warning, not silence |
| `cycle-export-star` | Cycle diagnostic carries the full chain, once per cycle |
| `cycle-barrel-self-import` | Both `import` and `import type` forms; severity differs |
| `peer-collision` | Peer at `src/hooks/` does not hide `src/utils/hooks/legacy.ts` |
| `monorepo-moon` | Three projects, a shared types package, a moon workspace marker, one project with two entries |
| `star-chain-deep` | A 2,000-file `export *` chain completes, exports the last file's names, and parses each file once |
| `tsconfig-extends-too-deep` | A 65-deep `extends` chain is `firkin::tsconfig::extends_depth`, not an abort |
| `symlinked-src` | A symlinked `src` that resolves outside the project root is `firkin::config::entry_escape` naming the resolved target, and no directory or file is created outside |
| `case-collision` | `src/a/index.ts` and `src/A/index.ts` entries are `firkin::workspace::output_collision` (exit code 1) on every file system, Linux included, because the whole canonical path is case-folded |
| `peer-barrels-converge` | Two entries whose barrels re-export each other: one `generate`, then `verify` exits 0 |
| `type-reexport-identity` | `facade.ts` re-exports `shapes.ts`'s type alias without `type`: the barrel has `export type { ... Shape } from "./shapes"`. The same bindings reached through two `export *` paths are emitted once, from the declaring file, with no warning. A name two stars bind differently is left out of that module with one `export.duplicate`; a named re-export shadows a star; `export type` and `as` aliases keep their names. The golden in `expected/index.ts` passes `tsc --noEmit --isolatedModules` (`tsconfig.isolated.json`, barrel only, since the fixture's own `facade.ts` is legal only without it); a barrel that takes `Shape` from `facade.ts` fails with TS1205. tsc resolves an ambiguous star to its first source, so it cannot check that rule; the pipeline test does |
| `type-reexport-kind` | A type re-exported through an intermediate file without `type` is `export type` in the barrel: named, aliased with `as`, through `export *`, through `import` then `export { X }`, and through an intermediate `export type` or `import type`. A value, an interface merged with a value, and `export * as ns` stay values. Under `tsc --noEmit --isolatedModules` (`tsconfig.isolated.json`) the only TS1205 errors are in the intermediate files, none in the barrel; a barrel that re-exports `FacadeShape` as a value adds one. After the declaration becomes a value, a replan in the same session emits the re-exports as values |
| `files-only-tsconfig` | A `files`-only tsconfig that matches no scanned files refuses to overwrite a non-empty barrel (`firkin::write::empty_barrel`) |
| `unknown-entry-name` | A `skip` name or `[entry.<name>]` table that names no entry is `firkin::config::unknown_entry` |
| `firkin-toml-extends` | `app/firkin.toml` extends `shared/base.toml`, which extends `shared/root.toml`: `type_format` comes from `root.toml`, `header = false` and `exclude` from `base.toml`, whose list replaces `root.toml`'s so `internal/` files are back in the barrel (`app/expected/index.ts`). `explain` names the file per key; both bases are plan inputs, and editing `base.toml` replans in the same session |

Expected `tsc` behavior in `nodenext-*` and `bundler-resolution` is the oracle for the specifier table in [03](03-tsconfig.md#specifier-extensions). If `tsc` disagrees with the table, the table is wrong.

## Property invariants

From the predecessor, kept:

Scanner:
1. Output is sorted.
2. Only `.ts`, `.tsx`, `.mts`, and `.cts` paths appear.
3. `shallow` emits only depth-1 paths.
4. `shallow` is a subset of `recursive`.
5. On a tree with no index files, `directory-modules` equals `recursive`.
6. `directory-modules` emits a subdirectory's index but nothing below that boundary.
7. `exclude_dirs` removes every path under an excluded directory.

Generator:
8. Deterministic: repeated calls return identical content.
9. Empty input gives an empty string and no diagnostics.
10. No export name appears twice across the output blocks (modifier form's `type ` prefix stripped before the check).
11. Re-export paths appear in non-decreasing order (a value block and a type block may share a path).

Added:
12. Thread-count independence: output and diagnostics are identical with 1 and N rayon threads.
13. Idempotence: generating twice writes nothing the second time.
14. Verify after generate is always in sync.
15. Any tsconfig `include` that matches no files yields an empty barrel and a diagnostic, never a panic.
16. Peer boundaries use path components: for any two directory names where one is a string prefix of the other, no cross-exclusion.
17. Session equivalence: for any sequence of file edits and config changes, a long-lived `Session` returns the same plan as a fresh one. This is the guard for the parse cache.
18. Input completeness: editing, adding or removing a file that is not among a plan's inputs, in a directory that is not among them either, leaves the plan unchanged. Watch, NAPI and the plugins depend on this.
19. One run converges: after one `generate`, `verify` is in sync, including entries whose barrels re-export each other.
20. Each file is parsed at most once per project in a run (session stats count parses). A workspace plan may parse a file once for each project that reaches it.

Path strategies exclude reserved names (`node_modules`, `dist`, `target`, `index`) and use short lowercase names so collisions occur.

## Oracles

| Oracle | Used for |
| --- | --- |
| `tsgo` (TS 7.1) / `tsc` `--listFilesOnly` | File-set computation |
| `tsgo` (TS 7.1) / `tsc` `--showConfig` | Merged config fields |
| `tsgo` (TS 7.1) / `tsc` `--noEmit` on generated output | Specifier correctness, type-only export correctness |
| `oxlint` with `import/no-cycle` | Cycle diagnostics agree on the cycle fixtures |

TS 7.1 (`tsgo`) / `tsc` is the dev and CI oracle for TypeScript checks. In CI, the `tsc` oracle check runs against generated barrels so specifier or file-set regressions fail the build.

## Boundary, E2E, and packaging tests (NAPI and plugins)

- Field mapping: for every option, JavaScript value in, expected Rust option out, no rename drift.
- Behavior: with the real addon, each option changes the output it claims to.
- Determinism across two calls and cache reset via `clearCache()`.
- Golden match for `simple-package` through the addon.
- Platform lookup shared between production and test code.
- Real Vite and Rolldown E2E builds verifying barrel generation, HMR/`add`/`unlink` updates, and error-diagnostic build failure.
- Clean tarball install verification (`npm pack` / `pnpm pack` installed into a clean directory exercising both the native `firkin`/`frk` CLI launcher and the NAPI addon).

Plugin tests are in [08](08-napi-and-plugins.md#plugin-tests).

## CLI integration tests

Rust integration tests in `crates/firkin/tests/` drive the real `firkin` binary across `generate`, `verify`, `explain`, `watch`, `init`, `schema`, unknown flags, and exit codes (`0`, `1`, `2`). Format tests cover `text`, `json`, and `toon` renderings, structured `michi` error output, and parity across formats.

## Benchmarks

`criterion`, `harness = false`, five benchmark groups in `crates/firkin/benches/pipeline.rs`:

| Bench | Shape | Predecessor median | `firkin` median |
| --- | --- | --- | --- |
| `scanner_small_tree` | 20 files | 246 us | 222 us |
| `scanner_large_tree` | 500 files | 1.30 ms | 896 us |
| `generator_dedup_hot` | 100 files, 500 symbols | 93 us | 104 us |
| `full_pipeline` | 235 files, warm cache | 3.63 ms | 2.17 ms |
| `workspace_verify_50_projects` | 50 packages, 400 files, warm cache | — | 3.99 ms |

Those numbers are from macOS arm64 (release with LTO). See [docs/benchmarks.md](../benchmarks.md) for full cold CLI and competitor measurements.

Planned groups, added with the performance work in [10](10-implementation-plan.md#m8-correctness-containment-and-speed): `star_chain_500` (500-file `export *` chain), `single_10k` (10,000 files, one entry), and `single_10k_builtins` (the same, with two Node builtin imports per file). The cold CLI on the same shapes is measured with `hyperfine`, reporting user plus system time, and recorded in [docs/benchmarks.md](../benchmarks.md).

Gate: a regression over 10% on `full_pipeline` p50 needs justification in the pull request. A performance change records before and after medians in `docs/benchmarks.md`. Not CI-gated until a stable runner class exists.

## Real-world corpus

A pinned list of public TypeScript libraries (commit SHAs, not branches). For each: generate barrels into a temp copy, run `tsc --noEmit`, record file count, wall time and diagnostics. Report-only on demand (`just corpus`), not part of `just ci`. Used to catch parser and tsconfig edge cases that fixtures miss, following `caliper`'s practice of validating against real libraries. The list, and how each library is configured and type-checked, live in `scripts/corpus.mjs`.

## Public API

`just check-api` runs `cargo semver-checks` on `orin-firkin` against the last version published to crates.io. The allowed release type is the pending bump `callisto status` reports for the package, which includes its fixed group: below 1.0 a minor bump may break the API and a patch may add to it; with no pending bump only a patch-level change passes. On the release PR, where `Cargo.toml` is already bumped, the version decides. It runs in `just ci` and CI's Public API job.

## Not in `just ci`

Mutation testing (`just mutants`), the corpus run, and benchmarks. Same as the sibling repos.
