# 0005. Module facts with binding identity; policy as a projection

**Status:** Proposed **Date:** 2026-12-30

## Context

The parse cache stores results that already have entry policy applied: the entry's own barrel and `@internal` stripping are baked into the cached export list. With a long-lived `Session` (watch, NAPI), changing `entries` returns a barrel that includes its own exports; a fresh session does not. Three other defects have the same root:

- Watch, the NAPI addon and `territory.ts` each guess which changes matter, by directory. An `export *` target outside the entry directory never triggers a rebuild.
- Peer barrels are read from disk, so barrels that re-export each other need two `generate` runs, and `generate && verify` fails after the first.
- Duplicates are judged by path shape. A type re-exported without `type` from another file wins over the file that declares it, and a false `export.duplicate` warning names them.

All four were reproduced on `d52c543` (see [11](../spec/11-research-and-decisions.md#performance-and-model-review-2026-12-30)).

## Decision

Cache facts, not results, and give every export the identity of its declaration.

- **Facts per module.** A file's cached value is policy-free: each export's name, kind, `@internal` flag and target. Key: `(canonical path, tsconfig)`.
- **Binding identity.** A binding is `(declaring file, local name)`. Re-exports resolve to bindings by walking export edges only (named, namespace and star re-exports), iteratively, with one memo per analyze pass (one entry barrel). Star semantics follow ECMA-262: a local export shadows a star export, a name from two star sources with different bindings is ambiguous, `default` never passes through `*`.
- **Policy as a projection.** An entry's export list is its scanned files' bindings, filtered by its own barrel, `@internal`, `omit` and convention excludes, with a count per reason. Two files exporting the same binding are not duplicates.
- **Plans carry their inputs.** `EntryPlan` records every file, directory and config it read. Watch, NAPI and the plugins decide relevance from it and keep no rule of their own.
- **Peer barrels come from plans.** A re-export of a peer barrel takes the peer's exports from its plan in the same run.

This is not a whole-package import graph. Only export edges are followed, as today; imports other than re-exports are never resolved for this purpose, so [ADR 0003](0003-cycle-scope-is-barrel-induced-cycles.md) and `PRINCIPLES.md` hold.

## Consequences

- Fixes the four defects above by construction, not by more cache-key fields.
- `#21`'s separate origin pass for duplicate detection becomes binding equality.
- The barrel-to-declaring-file map a test-time import rewrite needs falls out of the plan.
- Costs an estimated 1,500 to 2,500 changed lines in `analyzer`, `generator`, `session`, `watch`, the NAPI result types and `controller.ts`. Every cache invalidation test is re-proved against per-file stamps.
- Barrel bytes change only where today's output is wrong; snapshots, the `tsc` oracle and the corpus run guard the rest.
- The NAPI result gains `inputs`; `territory.ts` goes.

## Alternatives considered

- **Add the own barrel and project root to the cache key.** Fixes the stale cache only. Relevance, peer barrels and duplicates stay wrong, and the key grows with every new policy.
- **A query engine (Salsa).** Built for deep dependency chains with fine-grained invalidation. firkin has two levels, file facts and barrels; an early cutoff on unchanged facts gives the useful part.
- **A persisted index.** Would let cold CLI runs skip unchanged files. Out of scope by `PRINCIPLES.md`; if a measured repo needs it, it is an opt-in with its own ADR.
