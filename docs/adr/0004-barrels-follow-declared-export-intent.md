# 4. Barrels follow the package's declared export intent

**Status:** Proposed **Date:** 2026-12-29

## Context

A corpus run on public libraries showed barrels shaped by which path sorts first, not by what the package means to publish. remeda's barrel exported `isDeepEqual` from `src/internal/`, es-toolkit's `src/compat/index.ts` got `export { default } from "./_internal/copyArray"`, and the same run printed 309 `export.duplicate` warnings, almost all from `compat.ts` re-exporting the very functions it collided with. Teams had to hand-tune `skip`, `exclude` and `entries` to undo it, which is the work firkin exists to remove.

Packages already state their intent in four places firkin can read: `package.json` `exports`, the `@internal` tag, the `internal/` and `_`-prefix naming conventions, and re-exports that point at one declaration.

## Decision

The defaults follow those signals. Explicit configuration still wins over each one.

- **Entries from `exports`.** When `package.json` has an `exports` field and nothing sets `entries`, its subpaths define the barrels. `entries = "config"` restores `src/index.ts`. Without `exports`, nothing changes; `main`/`module`/`types` stay opt-in through `entries = "package-json"`. A subpath that maps to a file declaring its own exports is an implementation module, not a barrel: it is not an entry, firkin never writes it, its file stays an ordinary member of the barrel that contains it, and `entries.module-target` says so. A wildcard subpath (`./utils/*`) exposes files directly, so it is reported at `info`, not `warn`.
- **`@internal` is always left out.** `strip_internal` defaults to `true`. tsconfig `stripInternal` controls `.d.ts` emit only and no longer sets the default. `strip_internal = false` keeps tagged exports.
- **Convention-internal files are left out.** The built-in `exclude` default is `["**/internal/**", "**/_*", "**/_*/**"]`. Matches count under their own reason, `internal/ or _-prefixed path`, in the summary and in `firkin explain`. The default is matched below each entry's source directory, so an entry rooted inside `internal/` or a `_` directory keeps its files. Any `exclude` setting replaces the default, so `exclude = []` opts back in.
- **`export default` is never lifted.** A member file's default export stays out of the barrel, as `export *` already does. The summary counts it.
- **One binding is not a duplicate.** The analyzer records each export's origin (declaring file and local name), following named re-exports, `import`-then-`export` and `export *` across the analyzed files. Two exports with the same origin are one binding: the first file in sort order wins and no `export.duplicate` is raised. A real clash keeps the warning and the deterministic winner.
- **`omit = ["name", ...]`** (project, `[defaults]`, plugin `omit`) leaves named exports out of every barrel in the project. A name that matches no export is a `config.unmatched-omit` warning; names from workspace `[defaults]` are not checked per member.

Every export left out is counted per reason (`export default`, `@internal`, `omit`, and `own barrel` for an `export *` of the entry's own barrel) on the entry, the generate summary and `firkin explain`.

## Consequences

- Barrel content changes for any package with `exports`, `@internal` tags, `internal/` or `_` paths, or default exports in member files. That is a breaking change in output for a pre-1.0 minor.
- First runs on libraries like es-toolkit need no `firkin.toml`; the corpus entry's `entries = "package-json"` and `skip = ["util/hash"]` become redundant.
- The `exclude` default is a list, so setting `exclude` to add one pattern also drops the convention patterns. Users who want both list both. `firkin explain` shows the effective list and its source.
- A nested barrel subpath (`./array` mapping to `src/array/index.ts`) still takes its directory out of the root barrel, as `entries = "package-json"` always did. A package whose root re-exports its subpaths (es-toolkit) needs `entries = "config"` or an explicit `[entries]` until that peer rule changes.
- Detecting an implementation module parses each mapped target once per plan. A file firkin generated never declares its own exports, so it is never mistaken for one.
- Origin tracking is computed inside one entry's analyzed set. A re-export through a file outside the entry, or through a bare package specifier, has no shared origin and still warns.
- `firkin init` no longer writes `strip_internal` from tsconfig.

## Alternatives considered

- **A boolean `internal_files = true` switch.** Rejected: a second concept next to `exclude`, which already expresses "leave these paths out".
- **Keep `stripInternal` as the `@internal` default.** Rejected: the tag is the author's statement about the API; a project that ships no `.d.ts` still means it.
- **Silence `export.duplicate` when two paths share a directory prefix.** Already done for re-export chains by path shape. It cannot tell `compat.ts` re-exporting `array/chunk.ts` from two unrelated `chunk` functions; origins can.
