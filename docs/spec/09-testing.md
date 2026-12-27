# 09. Testing

Stack follows the sibling repos: `cargo nextest` plus `cargo test --doc`, `insta` for snapshots, `proptest`, `rstest`, `tempfile`, `trycmd` for CLI specs, `criterion` for benches. Line coverage gate: 90%, owned by the `coverage` recipe default in the `justfile`.

Rules (from `AGENTS.md`):

- Assert content, not presence: `assert_eq!` on the exact value.
- Unit tests live in `<module>/tests.rs` behind `#[cfg(test)] mod tests;`, never inline.
- A test guards every behavior change and fails without it.
- A function that mirrors an already-tested one gets a test asserting the same contract (sibling-path parity).
- Accept an `insta` snapshot change only after confirming the new output is correct, not just different.

## Fixtures

Layout: `fixtures/<name>/src/**`, optional `entries.json` or `firkin.toml`, goldens under `expected/`. Golden comparison is byte exact. The parity fixtures are listed in [02](02-baseline-behavior.md#fixtures). A result outside `src/` fails loudly instead of falling back to a default golden.

### New fixtures

Required by this spec. Each has a tsconfig that makes the behavior observable, and an expected `tsc --noEmit` pass.

| Fixture | Proves |
| --- | --- |
| `tsconfig-include-exclude` | `include`, `exclude` and `files` shape the file set; matches `tsc --listFilesOnly` |
| `tsconfig-extends-chain` | Relative `extends`, package-style `extends` from `node_modules`, array `extends`; later wins; paths resolve against the declaring config |
| `tsconfig-extends-replaces-lists` | An extending config's `include` replaces the base's |
| `tsconfig-configdir` | `${configDir}` resolves to the extending config's directory |
| `tsconfig-outdir-excluded` | `outDir` contents are never scanned |
| `strip-internal-from-tsconfig` | `stripInternal: true` strips `@internal` with no firkin setting; the explicit setting overrides |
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

Expected `tsc` behavior in `nodenext-*` and `bundler-resolution` is the oracle for the specifier table in [03](03-tsconfig.md#specifier-extensions). If `tsc` disagrees with the table, the table is wrong.

## Property invariants

From the predecessor, kept:

Scanner:
1. Output is sorted.
2. Only `.ts` and `.tsx` paths appear.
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

Path strategies exclude reserved names (`node_modules`, `dist`, `target`, `index`) and use short lowercase names so collisions occur.

## Oracles

| Oracle | Used for |
| --- | --- |
| `tsgo` (TS 7.1) / `tsc` `--listFilesOnly` | File-set computation |
| `tsgo` (TS 7.1) / `tsc` `--showConfig` | Merged config fields |
| `tsgo` (TS 7.1) / `tsc` `--noEmit` on generated output | Specifier correctness, type-only export correctness |
| `oxlint` with `import/no-cycle` | Cycle diagnostics agree on the cycle fixtures |

TS 7.1 (`tsgo`) is the fast local dev oracle for TypeScript checks, cutting fixture verification latency compared to JS `tsc`. Oracles are dev-only, pinned by version in the test harness, and skipped with a printed message when the tool is absent. In CI they are required (a skip in CI is a failure), mirroring the predecessor's `REQUIRE_NATIVE` gate.

## Boundary tests (NAPI and plugins)

- Field mapping: for every option, JavaScript value in, expected Rust option out, no rename drift.
- Behavior: with the real addon, each option changes the output it claims to.
- Determinism across two calls.
- Golden match for `simple-package` through the addon.
- Platform lookup shared between production and test code.

Plugin tests are in [08](08-napi-and-plugins.md#plugin-tests).

## CLI specs

`trycmd` executable Markdown for `generate`, `verify`, `explain`, `init`, `schema`, unknown flags and exit codes. The format snapshot tests cover text, JSON and TOON renderings of one result each, plus a differential test that all three contain the same facts.

## Benchmarks

`criterion`, `harness = false`, four groups carried over:

| Bench | Shape | Predecessor median |
| --- | --- | --- |
| `scanner_small_tree` | about 20 files | 246 microseconds |
| `scanner_large_tree` | about 500 files | 1.30 ms |
| `generator_dedup_hot` | 100 files, 500 symbols | 93 microseconds |
| `full_pipeline` | about 235 files, warm cache, `write_if_changed` short-circuits | 3.63 ms |

Those numbers are from one machine (macOS arm64, release with LTO). Re-baseline on the same machine class before treating any of them as a target.

Gate: a regression over 10% on `full_pipeline` p50 needs justification in the pull request. Not CI-gated until a stable runner class exists. Add `workspace_verify_50_projects` for the monorepo target in [01](01-product-and-scope.md#success-criteria).

## Real-world corpus

A pinned list of public TypeScript libraries (commit SHAs, not branches). For each: generate barrels into a temp copy, run `tsc --noEmit`, record file count, wall time and diagnostics. Report-only on demand (`just corpus`), not part of `just ci`. Used to catch parser and tsconfig edge cases that fixtures miss, following `caliper`'s practice of validating against real libraries.

## Not in `just ci`

Mutation testing (`just mutants`), the corpus run, and benchmarks. Same as the sibling repos.
