# 04. Cycles and diagnostics

## Scope

firkin reports cycles that a barrel creates or takes part in. General import cycles are oxlint's `import/no-cycle`, which is built on the same OXC module record, uses `oxc_resolver` with tsconfig `paths`, and ran on a 126,000-file repository in about 7 seconds in the vendor's published figures. Duplicating that rule would be worse than calling it.

| Level | Detects | Cost | Status |
| --- | --- | --- | --- |
| 1 | `export *` cycle met while following star re-exports | None beyond the existing visited-set | Build in M3 |
| 1b | A file inside a barrel's territory that imports from that barrel (directly or through another barrel) | One resolved import list per file; the module record already holds the imports | Build in M3 |
| 2 | Any import cycle in the package | A full module graph over every scanned file | Not built. Point users to `import/no-cycle`. Revisit only on demand |

Level 1b is the barrel cycle people hit in practice: `components/Button.tsx` imports `{ useTheme } from "../index"`, the barrel re-exports `Button`, and bundlers or test runners hit a half-initialized module. It is cheap to find because firkin already knows the barrel's output path and every file under it.

## Level 1: export-star cycle

The analyzer already guards the recursion with a visited set, and a revisit returned an empty list. Keep the guard. Add a call stack (`Vec<Utf8PathBuf>`) threaded through the recursion. On revisit, emit:

```
[warn] src/hooks/index.ts: export * cycle: src/hooks/index.ts -> src/utils/index.ts -> src/hooks/index.ts
```

Code `cycle.export-star`. Structured fields: `chain` (ordered list of paths). Every file in the chain contributes no names beyond the cut point, and the message says so. One diagnostic per distinct cycle, deduplicated by the sorted set of files so parallel analysis does not print it once per entry file.

## Level 1b: barrel self-import

For each analyzed file, resolve each import and re-export specifier with `oxc_resolver` (tsconfig attached). If a specifier resolves to an entry's output path, or to a directory whose index is an entry's output path, emit:

```
[warn] src/components/Button.tsx: imports its own barrel src/index.ts (import { useTheme } from "../index"). Import ./theme directly.
```

Code `cycle.barrel-self-import`. Fields: `file`, `barrel`, `specifier`. Only imports whose resolved target is the file's own entry barrel or a peer's barrel count. An import of a peer's barrel reports as `cycle.peer-barrel-import`, with the same fields and severity. Type-only imports (`import type`) are erased at emit and do not create runtime cycles: report them as `info`, not `warn`.

Severity is configurable: `cycles = "warn" | "error" | "off"` in `firkin.toml`, default `warn`. `error` makes `generate` and `verify` exit 1, for CI.

## Graph crate, if level 2 is ever built

Use `michi-graph`, not `petgraph`. It is already in the suite (`callisto` uses it for dependency validation), it has no dependencies of its own, and its validation returns every problem at once with one concrete loop per cycle and deterministic ordering. `monokl` rejected `petgraph` for similar reasons: the graph handle leaks into public types and the dependency tree grows for algorithms the suite does not use. See [ADR 0003](../adr/0003-cycle-scope-is-barrel-induced-cycles.md).

## Silent drops to fix

The predecessor lost information in places the source spec shows. Each becomes a diagnostic.

| Where | Predecessor behavior | firkin |
| --- | --- | --- |
| `export * from "pkg"` (bare specifier) | Names omitted; no diagnostic in the source that was reviewed | warn `star.unresolved`: names from `pkg` cannot be listed. Lists the specifier. With a resolver and a workspace package, resolve it ([05](05-monorepo.md#cross-package-star-re-exports)) |
| `export * from "./missing"` | Empty list | warn `star.missing-target` with the specifier and the resolved path tried |
| Star re-export cycle | Empty list | `cycle.export-star` (above) |
| Duplicate name across files | Warn, first path wins | Keep. Add the winning path in a structured field |
| Skipped files (defaults, patterns, tsconfig) | Not counted | `explain` reports counts per reason. `generate` prints one info line with the total |
| Invalid exclude pattern | Warn | Keep |
| Duplicate-warning attribution | Reported against the later file even when it is the true definition site | Open (known gap 9). Report both paths |

## Diagnostic model

```
Diagnostic { level, code, message, file?, fields? }
```

- `level`: `error`, `warn`, `info`.
- `code`: stable, dotted, lowercase (`cycle.export-star`, `star.unresolved`, `scan.invalid-pattern`, `tsconfig.derived`). Codes are permanent after 1.0, so add few and broad ones.
- `message`: one sentence naming the cause and the fix.
- `fields`: a small ordered map (`BTreeMap`) of structured values, for agents and JSON output.

Core diagnostics are plain data. The output layer renders them through michi ([07](07-cli-and-output.md)).

Ordering: diagnostics sort by file path, then code, then message. Determinism applies to diagnostics as much as to barrel text.

Diagnostics that explain a derived choice are `info` with code prefix `derived.` (for example `derived.specifier-extension`). They print only with `--verbose` or in `explain`, so the default output stays short.
