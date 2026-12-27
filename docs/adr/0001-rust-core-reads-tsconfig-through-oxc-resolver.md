# 1. Rust core reads tsconfig through oxc_resolver

**Status:** Accepted **Date:** 2026-12-25

## Context

The predecessor kept tsconfig reading in JavaScript and passed derived regex strings across the NAPI boundary. The reason was a past bug: a simple Rust path walker missed package-style `extends` (for example `@org/tsconfig/library`) that the JavaScript side resolved with Node's resolver, so two walkers disagreed. The cost of that split is that a standalone CLI, a monorepo mode and a workspace-wide `verify` have no tsconfig awareness without a JavaScript runtime, and the derivation was never wired up in the predecessor's source set.

`oxc_resolver` implements Node resolution including `extends` from `node_modules` (`extended_paths()`), `paths`, and module resolution.

## Decision

The Rust core reads tsconfig. There is exactly one loader, in `crates/firkin`, behind one function. `oxc_resolver` owns `extends` chain resolution (`extended_paths()`), `paths`, and module resolution. firkin's loader walks that resolved chain to read and merge the additional compiler and file-set fields (`include`, `exclude`, `files`, `outDir`, `declarationDir`, `rootDir`, `stripInternal`, `module`, `moduleResolution`, `allowImportingTsExtensions`, `rewriteRelativeImportExtensions`, `allowJs`, `contentMappers`) using TypeScript's inheritance rules and TS 7.0/7.1 defaults (`module: esnext`, `rootDir` defaulting to the tsconfig directory, `baseUrl`/`node10`/`classic` removed in TS 7.0, and an info diagnostic when `contentMappers` is present). The JavaScript side passes the project directory and options, never derived tsconfig values. `tsc`/`tsgo` (`--showConfig` and `--listFilesOnly`) are the test oracles.

## Consequences

- The standalone CLI, plugins and moon tasks behave the same, with no JavaScript runtime needed for tsconfig.
- The divergence risk that motivated the old split is controlled by oracle tests instead of by language boundary.
- `oxc_resolver` becomes a core dependency, also serving star-re-export resolution and cycle detection.
- firkin owns the merge logic for file-set and extra compiler fields along the `extended_paths()` chain and keeps it aligned with TypeScript changes (`${configDir}` in 5.5, TS 7.0/7.1 defaults).
- Spike 0.1 verifies the exact `oxc_resolver` API at the pinned version.

## Alternatives considered

- **Keep tsconfig in JavaScript.** Rejected: no standalone CLI parity, no monorepo mode without Node.
- **Shell out to `tsc --showConfig`.** Exact, but requires TypeScript installed and adds hundreds of milliseconds per project. Kept as a test oracle only.
