# 04. Cycles and diagnostics

## Scope

firkin reports cycles that a barrel creates or takes part in. General import cycles are oxlint's `import/no-cycle`, which is built on the same OXC module record, uses `oxc_resolver` with tsconfig `paths`, and ran on a 126,000-file repository in about 7 seconds in the vendor's published figures. Duplicating that rule would be worse than calling it.

| Level | Detects | Cost | Status |
| --- | --- | --- | --- |
| 1 | `export *` cycle met while following star re-exports | None beyond the iterative star walk | Shipped |
| 1b | A file inside a barrel's territory that imports its own barrel or a peer barrel | One resolved import list per file; the module record already holds the imports | Shipped |
| 2 | Any import cycle in the package | A full module graph over every scanned file | Not built. Point users to `import/no-cycle`. Revisit only on demand |

Level 1b is the barrel cycle people hit in practice: `components/Button.tsx` imports `{ useTheme } from "../index"`, the barrel re-exports `Button`, and bundlers or test runners hit a half-initialized module. It is cheap to find because firkin already knows the barrel's output path and every file under it.

## Level 1: export-star cycle

The star walk is iterative: an explicit stack holds the current path and a memo for one analyze pass (one entry barrel) holds each finished file's star exports. A file met again while it is still on the stack is a cycle. Emit:

```
[warn] src/hooks/index.ts: export * cycle: src/hooks/index.ts -> src/utils/index.ts -> src/hooks/index.ts
```

Code `cycle.export-star`. Structured fields: `chain` (ordered list of paths). Every file in the chain contributes no names beyond the cut point, and the message says so. One diagnostic per distinct cycle, deduplicated by the sorted set of files so parallel analysis does not print it once per entry file.

## Level 1b: barrel self-import and peer barrel import

For each analyzed file, resolve each import and re-export specifier with `oxc_resolver` (tsconfig attached). If a specifier resolves to the file's own entry barrel (or a directory whose index is that barrel), emit `cycle.barrel-self-import`:

```
[warn] src/components/Button.tsx: imports its own barrel src/index.ts (import { useTheme } from "../index"). Import ./theme directly.
```

If a specifier resolves to a sibling peer entry's barrel within the same package, emit `cycle.peer-barrel-import` at the same severity. Both carry fields `file`, `barrel`, and `specifier`. Type-only imports (`import type`) are erased at emit and do not create runtime cycles: report them as `info`, not `warn`.

Severity is configurable: `cycles = "warn" | "error" | "off"` in `firkin.toml`, default `warn`. `error` makes `generate` and `verify` exit 1, for CI.

## Graph crate, if level 2 is ever built

Use `michi-graph`, not `petgraph`. It is already in the suite (`callisto` uses it for dependency validation), it has no dependencies of its own, and its validation returns every problem at once with one concrete loop per cycle and deterministic ordering. `monokl` rejected `petgraph` for similar reasons: the graph handle leaks into public types and the dependency tree grows for algorithms the suite does not use. See [ADR 0003](../adr/0003-cycle-scope-is-barrel-induced-cycles.md).

## Silent drops to fix

The predecessor lost information in places the source spec shows. Each is surfaced as a diagnostic.

| Where | Predecessor behavior | firkin |
| --- | --- | --- |
| `export * from "pkg"` (bare specifier) | Names omitted; no diagnostic | warn `star.unresolved`: names from `pkg` cannot be listed. Lists the specifier |
| `export * from "./missing"` | Empty list | warn `star.missing-target` with the specifier and the resolved path tried |
| Star re-export cycle | Empty list | `cycle.export-star` (above) |
| Duplicate name across files | Warn, first path wins | warn `export.duplicate` with `symbol`, `winning`, and `losing` fields when the two files export different bindings. The same binding reached through two files is not a duplicate. A name two `export *` targets of one file bind differently is left out of that file (ECMA-262): warn `export.duplicate` on that file with `symbol`, `first`, and `second` (the declaring files) |
| `export default` in a member file | Lifted as `export { default }` | Left out of the barrel and counted under `export default` |
| `@internal` and `omit` exports | Not counted | Counted per reason on the entry, in the generate summary and in `explain` |
| Re-export whose name only comes back around a cut | Not applicable | Left out and counted: `own barrel` when the route passes an `export *` of the entry's own barrel, else `export * cycle` (no file declares the name; `cycle.export-star` names the cycle) |
| `skip` name or `[entry.<name>]` table that names no entry | Ignored | error `firkin::config::unknown_entry` naming the name and the closest entry. File lists and tables are checked per project. In a `--workspace` run a CLI or programmatic `skip` name needs to exist in only one project, and the suggestion comes from the union of entry names ([06](06-config.md#files-and-precedence)) |
| Skipped files (defaults, patterns, tsconfig) | Not counted | `explain` reports counts per reason; `generate` prints the total skipped count |
| Invalid exclude pattern | Warn | warn `scan.invalid-pattern` |

## Diagnostic model

```
Diagnostic { level, code, message, file?, fields? }
```

- `level`: `error`, `warn`, `info`.
- `code`: stable, dotted, lowercase (`cycle.export-star`, `star.unresolved`, `scan.invalid-pattern`, `derived.specifier-extension`). Codes are permanent after 1.0, so add few and broad ones. In Rust the code is a `DiagnosticCode` enum, so a typo does not compile; the wire form is the dotted string.
- `message`: one sentence naming the cause and the fix.
- `fields`: a small ordered map (`BTreeMap`) of structured values, for agents and JSON output.

Core diagnostics are plain data. The output layer renders them through michi ([07](07-cli-and-output.md)).

Ordering: diagnostics sort by file path, then code, then message. Determinism applies to diagnostics as much as to barrel text.

Diagnostics that explain a derived choice are `info` with code prefix `derived.` (such as `derived.specifier-extension` and `derived.lazy-barrel`). They print only with `--verbose` or in `explain`, so default output stays short. The earlier draft code `tsconfig.derived` is retired in favor of `derived.*`.

## Top-level side effects

The analyzer records, per file, whether the module may run code with an effect when it loads. The rule is syntactic and conservative. A top-level statement is side-effect-free only when it is:

- an import with bindings or an `import type` (a bare `import "./x"` or `import {} from "./x"` counts as a side effect);
- an export or re-export without a declaration, or `export as namespace`;
- a function, enum, type alias, interface, ambient (`declare`) or `import x = A.B` declaration;
- a class without decorators, static blocks, effectful static initializers or an effectful `extends` expression;
- a namespace whose body follows the same rule;
- a `const`, `let` or `var` binding to a plain identifier whose initializer is absent, a literal, an identifier, a function or arrow, a template, unary (not `delete`), object or array expression built from those (no spread), a `/* @__PURE__ */` call or `new` with such arguments, or one of those wrapped in `as`, `satisfies`, `!` or parentheses;
- `export default` or `export =` of such an expression.

Anything else counts, at one of two strengths:

- **Certain:** the statement runs code by design. A bare import, an expression statement, control flow, a `using` declaration, a decorator or a static block.
- **Possible:** a binding initializer, destructuring (it may run getters), default export, `export =`, `extends` clause or static field calls code the syntax cannot see into, as in `export const x = create()`. A file that cannot be read or parsed is possible too.

A possible effect usually only computes an export, and dropping it with its unused exports is what `"sideEffects": false` asks for, so only certain effects warn.

The `sideEffects` check covers every module under the project root that the project's barrels read, `export *` targets outside the entry's source directory included. A module outside the project root belongs to another package, whose own `sideEffects` field governs it. A member file the barrel never loads at run time is left out: one it re-exports nothing from, and, with `type_format = "declaration"`, one it re-exports only types from (`export type` is erased; `export { type T }` still loads the module under `verbatimModuleSyntax`):

| `package.json` `sideEffects` | No reached module has an effect | Possible effects only | Some certain effect |
| --- | --- | --- | --- |
| absent, or not a boolean or array | info `derived.lazy-barrel` | nothing | nothing |
| `false` | nothing | nothing | warn `package.side-effects-conflict` |
| `true`, or an array of globs | nothing | nothing | nothing (the package decided) |

## Implemented diagnostic catalog

| Code | Default level | Meaning |
| --- | --- | --- |
| `config.ignored-defaults` | `warn` | A `firkin.toml` that is not the workspace root's has a `[defaults]` table, which is ignored |
| `config.unmatched-omit` | `warn` | A name in the project's own or CLI `omit` matches no export in any of the project's entries; workspace `[defaults]` names are not checked per member |
| `cycle.barrel-self-import` | `warn` / `error` / `info` | File imports its own entry barrel (`info` for erased `import type`) |
| `cycle.export-star` | `warn` / `error` | Recursive `export *` loop encountered while following transitive star re-exports |
| `cycle.peer-barrel-import` | `warn` / `error` / `info` | File imports a peer entry's barrel (`info` for erased `import type`) |
| `derived.lazy-barrel` | `info` | `package.json` has no `sideEffects` field and no module the barrels reach has top-level side effects, so `"sideEffects": false` is safe to add (Rolldown/Rspack lazy barrel skipping). Withheld when any reached module has side effects |
| `derived.specifier-extension` | `info` | Records how `specifier_extension = "auto"` resolved from `tsconfig.json` and `package.json` |
| `entries.module-target` | `info` | A `package.json` subpath maps to a file that declares its own exports; it is published as written and is not an entry |
| `entries.unmapped` | `warn` / `info` | A `package.json` `exports` key could not be mapped unambiguously to a source file when entries come from `package.json` (`info` for wildcard subpaths, which expose files directly) |
| `export.duplicate` | `warn` | Two scanned files export different bindings under the same name, or two `export *` targets of one file do |
| `export.specifier-collision` | `warn` | Two source files resolve to the same generated module specifier |
| `export.unsupported-assignment` | `warn` | File uses CommonJS `export = ...` syntax that cannot be emitted as named ESM exports |
| `io.read-error` | `error` | Source file could not be read during analysis |
| `package.side-effects-conflict` | `warn` | `package.json` sets `"sideEffects": false`, but modules the barrels reach certainly run code at load time, which bundlers may drop; `count` is how many, `files` lists them (project-relative, sorted) |
| `parse.syntax-error` | `error` | OXC parser reported syntax errors in a source file |
| `plan.peers-unsettled` | `warn` | Entries whose sources re-export each other's barrels never settle: a replanning pass brings back an earlier state, or 64 passes go by; `entries` lists them, and their barrels are from the last pass |
| `project.disabled` | `info` | The project sets `enabled = false`, so no barrel is generated |
| `scan.empty-tsconfig-match` | `warn` | `tsconfig.json` `include`/`files` matched zero files in the entry's source directory |
| `scan.invalid-pattern` | `warn` | User-supplied exclude glob failed to compile |
| `scan.missing-source-dir` | `warn` | Entry's source directory does not exist on disk |
| `scan.nested-project` | `info` | Scanner skipped a nested project directory containing its own `package.json` and `tsconfig.json` |
| `scan.non-utf8-path` | `warn` | Scanner skipped a filesystem path that is not valid UTF-8 |
| `scan.walk-error` | `warn` | Filesystem walk error encountered while scanning; scanning continues |
| `star.missing-target` | `warn` | Relative or alias `export *` target does not exist on disk and is not a peer barrel planned in the same run |
| `star.unresolved` | `warn` | Bare or external `export *` specifier cannot be enumerated |
| `tsconfig.allow-js` | `info` | `tsconfig.json` enables `allowJs`, while `.js`/`.jsx` files are not scanned |
| `tsconfig.content-mappers` | `info` | `tsconfig.json` defines `contentMappers`, while mapped non-TypeScript assets are not scanned |
| `tsconfig.diagnostic` | `warn` | Warning or invalid glob reported while loading `tsconfig.json` |
| `watch.cycle-error` | `error` | Watch rebuild failed for a project |
| `watch.notify-error` | `warn` | File-watcher backend reported an error event |
| `workspace.invalid-glob` | `warn` | A workspace member glob failed to compile and is ignored |
| `workspace.non-utf8-path` | `warn` | Workspace discovery skipped a directory whose path is not valid UTF-8 |
| `workspace.project-error` | `error` | One workspace project failed to plan or execute; sibling projects continue |
| `workspace.skip-unchecked` | `warn` | `--skip` names were not checked against every project because a project failed to plan; `names` lists them |
| `workspace.skipped-projects` | `info` | Summary count of projects skipped during workspace discovery (`enabled = false` or non-library heuristic) |
| `workspace.walk-error` | `warn` | Filesystem walk error encountered during workspace discovery; discovery continues |
