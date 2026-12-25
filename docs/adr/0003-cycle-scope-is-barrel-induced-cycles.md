# 3. Cycle detection covers barrel-induced cycles only

**Status:** Proposed **Date:** 2026-12-25

## Context

Circular dependencies are the sharpest complaint about barrel files, and no barrel generator reports them. oxlint already ships `import/no-cycle` over the full import graph, built on the same OXC module record and `oxc_resolver`. A full graph in firkin would duplicate it and add cost to every run.

## Decision

firkin reports two kinds: an `export *` cycle met while following star re-exports (level 1), and a file under a barrel's territory that imports its own or a peer's barrel (level 1b). It does not build a whole-package import graph. If one is ever built, it uses `michi-graph`, not `petgraph`.

## Consequences

- Cost stays near zero: level 1 reuses the analyzer's visited set, and level 1b needs one resolved import list per file.
- Users keep `import/no-cycle` for general cycles. Docs say so.
- Diagnostics are `warn` by default and `error` on request, for CI.
- Type-only imports are reported at `info`, since they are erased at emit.
- The same `oxc_resolver` instance serves star resolution, `paths` and cycle detection.

## Alternatives considered

- **Full import graph with `petgraph`.** Rejected: duplicates a maintained lint rule, and `petgraph` leaks its handle type into public types and widens the dependency tree, the reasons `monokl` rejected it.
- **No cycle detection.** Rejected: the barrel self-import is the cycle users hit most, and firkin has the information to find it.
