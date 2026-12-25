# 1. Rust core reads tsconfig through oxc_resolver

**Status:** Proposed **Date:** 2026-12-25

## Context

The predecessor kept tsconfig reading in JavaScript and passed derived regex strings across the NAPI boundary. The reason was a past bug: a simple Rust path walker missed package-style `extends` (for example `@org/tsconfig/library`) that the JavaScript side resolved with Node's resolver, so two walkers disagreed. The cost of that split is that a standalone CLI, a monorepo mode and a workspace-wide `verify` have no tsconfig awareness without a JavaScript runtime, and the derivation was never wired up in the predecessor's source set.

`oxc_resolver` implements Node resolution including `extends` from `node_modules`, and exposes a `TsConfig` with `files`, `include`, `exclude`, `extends`, `references` and `compiler_options`.

## Decision

The Rust core reads tsconfig. There is exactly one walker, in `crates/firkin`, behind one function. It uses `oxc_resolver` for `extends` resolution and `paths` mapping, and merges `include`, `exclude` and `files` with TypeScript's rules where `oxc_resolver` does not. The JavaScript side passes the project directory and options, never derived tsconfig values. `tsc --showConfig` and `tsc --listFilesOnly` are the test oracles.

## Consequences

- The standalone CLI, plugins and moon tasks behave the same, with no JavaScript runtime needed for tsconfig.
- The divergence risk that motivated the old split is controlled by oracle tests instead of by language boundary.
- `oxc_resolver` becomes a core dependency, also serving star-re-export resolution and cycle detection.
- If `oxc_resolver` does not expose merged file-set fields, firkin owns that merge logic and must keep it correct as TypeScript adds features (`${configDir}` came in 5.5).
- Spike 0.1 amends this ADR with the chosen outcome.

## Alternatives considered

- **Keep tsconfig in JavaScript.** Rejected: no standalone CLI parity, no monorepo mode without Node.
- **Shell out to `tsc --showConfig`.** Exact, but requires TypeScript installed and adds hundreds of milliseconds per project. Kept as a test oracle only.
