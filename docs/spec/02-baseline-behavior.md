# 02. Baseline behavior

The behavior contract carried over from the predecessor tool (`auto-barrel`, a Rust and NAPI barrel generator). This file states what firkin must do, in prose. It is the parity target for milestone M1. Where firkin intentionally changes behavior, the change is marked **Changed** and explained.

## Pipeline

```
resolve config -> per entry: scan -> analyze (parallel) -> generate -> write | verify
```

1. Resolve config: entries, skips, per-entry settings, peer boundaries ([entries](#entries-and-peer-boundaries)).
2. Scan: list candidate source files for the entry.
3. Analyze: parse each file once with OXC and classify its exports. Files run in parallel with Rayon, reusing one OXC `Allocator` per worker thread via `map_init` and `Allocator::reset()`.
4. Generate: sort, dedupe and format the barrel text.
5. Write: only when the content differs. Verify mode compares instead of writing.

Every stage returns diagnostics instead of aborting. A failure in one entry produces an error result for that entry; other entries still run.

## Scanner

Candidate files are `.ts`, `.tsx`, `.mts`, and `.cts` files under the entry's source directory.

| Rule | Behavior |
| --- | --- |
| Default exclude patterns | File names matching `\.test\.`, `\.stories\.`, `\.spec\.`, `\.d\.ts$`, `\.d\.mts$`, or `\.d\.cts$` are excluded. Matching is on the file name, not the path |
| User exclude patterns | Added to the defaults. An invalid pattern is reported as a warn diagnostic and ignored. Never dropped silently |
| Convention-internal paths | **Changed.** The built-in `exclude` default is `["**/internal/**", "**/_*", "**/_*/**"]`: files under an `internal/` directory and `_`-prefixed files or directories. Counted under `internal/ or _-prefixed path`. Any `exclude` setting replaces it; `exclude = []` keeps those files ([ADR 0004](../adr/0004-barrels-follow-declared-export-intent.md)) |
| Default deny directories | `node_modules`, `.git`, `.svn`, `.hg`, `dist`, `build`, `out`, `target`, `.cache`, `.turbo`, `.moon`, `.next`, `.nuxt`, `.vite`, `coverage`. Not configurable. The scan root itself is exempt, so an entry can point inside `node_modules` on purpose |
| Entry-level `exclude_dirs` | A directory-name component match at any depth. See [known gap](11-research-and-decisions.md#carried-over-known-gaps) 5 |
| Non-UTF-8 paths | Skipped with a warn diagnostic |
| Walk errors | Warn diagnostic, scan continues |
| Order | Output is sorted by relative path |

**Changed.** The file set is also filtered by tsconfig `include`, `exclude` and `files` ([03](03-tsconfig.md#file-set)). The default patterns above stay as a floor for projects with no tsconfig.

### Depth modes

| Mode | Behavior |
| --- | --- |
| `recursive` (default) | Every matching file under the root |
| `shallow` | Only files directly in the root |
| `directory-modules` | Descend directories, but stop at any subdirectory that contains an `index.tsx` or `index.ts` and emit that index file as the module. A directory with both emits `index.tsx`. The root is exempt from the boundary check, since the barrel being generated may itself be `<root>/index.ts`. Excluded directories are skipped before the boundary check. Default-denied directories are skipped in this mode too |

## Analyzer

Input is one file path. Output is a list of exports, each `{ name, kind, origin }` with `kind` either `type` or `value`. `origin` is the declaring file and local name, followed through named re-exports, `import`-then-`export`, and `export *` within the analyzed files; it is absent when the binding comes from a bare package specifier or a file outside the entry.

Source of truth is OXC's module record: local exports, indirect exports (`export { a } from`), and star exports. A parse error is an error for that file, with the parser messages joined.

| Case | Behavior |
| --- | --- |
| `export type`, `export interface`, `export type { }` | kind `type` |
| Anything else exported | kind `value` |
| Declaration merging (`interface X` plus `const X`, enum plus namespace) | One export. If any declaration is a value, the export is `value`. A value never downgrades to `type` |
| Function overloads | One `value` export |
| Destructured exports (`export const { a, b: c } = obj`) | One export per bound name |
| `export { A as B } from "./x"` | Exported name is `B` |
| Default export | Name `default`. Star re-exports never pass `default` through (ECMA-262). **Changed.** The generator never lifts a member file's `default` into a barrel; it is counted as left out |
| `export * from "./x"` | Follow transitively when the specifier resolves to a file. Names merge as above |
| `export type * from "./x"` | Same, and every resulting kind is forced to `type` |
| `export * as ns from "./x"` | One `value` export named `ns`. Assumed from the module-record model; spike 0.2 confirms how OXC reports it |
| Star re-export cycle | Cycle guard on the set of visited files. **Changed.** A revisit yields a diagnostic with the cycle path ([04](04-cycles-and-diagnostics.md)) |
| Missing target file | Empty export list for that target, plus a diagnostic. **Changed.** The predecessor returned empty without saying why |
| Bare specifier star re-export (`export * from "pkg"`) | Names cannot be enumerated without a resolver. **Changed.** Warn diagnostic naming the specifier ([04](04-cycles-and-diagnostics.md#silent-drops-to-fix)) |

### `@internal` stripping

By default, an export preceded by a block comment containing `@internal` is omitted and counted.

- Comments are positional in OXC, not attached to nodes. Find the closest preceding block comment whose end is at or before the statement start.
- Inspect the source slice between that comment's end and the statement's start. It must contain only whitespace and at most one blank line (newline-safe for LF, CRLF, and indentation). Any non-whitespace token or more than one blank line means the comment is unrelated and the export is kept.
- A statement such as `export { A, B, C } from "..."` is one statement. Cache the result per statement start offset.
- Star re-export statements honor the tag too.

**Changed.** `strip_internal` defaults to `true`, independent of tsconfig `stripInternal` ([03](03-tsconfig.md#stripinternal), [ADR 0004](../adr/0004-barrels-follow-declared-export-intent.md)). `strip_internal = false` keeps tagged exports. An `@internal` `export *` statement counts as one omitted export.

### Parse cache

A process-lifetime cache (part of the unified `Session`) avoids re-parsing across entries, workspace projects, watch rebuilds and plugin invocations.

- Key: 3-tuple of `(canonical_path, strip_internal, Option<tsconfig_path>)` (both `@internal` stripping and tsconfig `paths` resolution affect the output).
- Value: the export list and every transitively visited file with its `(mtime, len)` and BLAKE3 content hash computed from the bytes read.
- Lookup validates each dependency: if `(mtime, len)` matches, take the fast path; otherwise re-read the file and compare the BLAKE3 hash. Any hash mismatch is a miss, so editing `helpers.ts` invalidates a facade that does `export * from "./helpers"`, while touch-only mtime bumps avoid re-parsing.
- Recording the BLAKE3 hash from the read buffer closes the predecessor's read-then-stat race (resolves [open question 5](11-research-and-decisions.md#open-questions)).
- Validation clones a reference-counted entry under a read lock and releases the lock before touching the file system.

## Generator

Input is the per-file export lists for one entry plus the type format. Output is the barrel text and diagnostics.

1. Sort files by relative path, ascending.
2. For each file with exports, compute the specifier from the relative path: strip `.ts`, `.tsx`, `.mts`, or `.cts` (or rewrite to `.js`/`.mjs`/`.cjs` under `nodenext`), then strip a trailing `/index` when extensionless (unless the whole path is just `index`). The strip applies in every depth mode.
3. Leave out every `default` export and every name in `omit`, counting each per reason (`export default`, `omit`; `@internal` comes counted from the analyzer). A name in `omit` that no file exports is a `config.unmatched-omit` warning.
4. Dedupe export names across files. The first file in sorted order wins. A later file exporting the same name is dropped.
5. A duplicate raises a warn diagnostic (`Duplicate export "X" from "<losing>", already exported from "<winning>"`) unless both exports have the same origin (one binding re-exported), or the two paths look like a re-export chain: one path is a prefix directory of the other, or they share a parent and one basename is `index`.
6. Emit per type format:
   - `declaration` (default): `export { v1, v2 } from "<path>";` then, when there are types, `export type { t1, t2 } from "<path>";`.
   - `modifier`: one line, `export { v1, type t1 } from "<path>";`.
7. Names sort case-insensitively, with a case-sensitive tie-break (matches eslint-plugin-import's default).
8. By default (`header = true`), prepend the 1-line deterministic header `// Generated by firkin. Do not edit.` to non-empty output so humans and agents recognize generated files. Set `header = false` in `firkin.toml` to omit it.
9. The text ends with a single newline. No exports at all gives an empty string.

**Changed.** Specifier extension depends on `moduleResolution` ([03](03-tsconfig.md#specifier-extensions)), and the 1-line generated header is on by default (`header = false` reproduces headerless predecessor goldens). The rules above describe the extensionless form.

## Writer

- **Safe overwrite guard (Changed).** Before overwriting an existing target file, parse it with OXC. If it contains hand-written non-export statements (anything other than comments, `export` declarations, empty `export {};` markers, and the generated header), refuse to overwrite and return `FirkinError::NonBarrelTarget` unless `--force` is set.
- Compare LF-normalized existing and new content. Equal means no write and `changed: false`. CRLF versus LF differences must not trigger a rewrite, since a spurious rewrite re-triggers watchers.
- Create parent directories as needed.
- **Changed.** Write atomically (temp file in the same directory, then rename), matching `callisto`'s file-write invariant.

## Verify

Generates the content without writing, then compares with the file on disk.

Result: `in_sync`, a `diff`, `missing_exports` (expected but absent) and `extra_exports` (present but not expected), plus diagnostics. Diagnostics from the scanner and generator must be included, or a stale result has no stated cause.

**Changed.** The predecessor found existing names by regex over `export { }` blocks. Parse the existing barrel with OXC instead, so aliases, comments and multi-line blocks do not confuse the diff.

## Entries and peer boundaries

A package can have several entries (`index`, `server`, `icons/brands`). Each is a name and an output path. **Changed.** When `package.json` has an `exports` field and no `entries` setting exists, its subpaths are the entries ([05](05-monorepo.md#entries-from-packagejson)). Otherwise the default is `{ index: "src/index.ts" }`. A name in `skip` is generated by another tool and not written, but its territory still blocks live entries.

For every other entry (a peer), compare directories by path component, never by string prefix (`src/foo` must not match `src/foobar`):

| Peer's source dir relative to this entry's | Effect on this entry |
| --- | --- |
| Strictly inside it (`src/` versus `src/icons/`) | Add the peer's first path segment to this entry's excluded directories |
| The same directory (`src/index.ts` and `src/server.ts`) | Add the peer's output path to a list of files dropped during analysis |
| Disjoint, or the peer contains this entry | No effect (the containing peer applies the rule to itself) |

Both lists are sorted and deduped so serialized output is deterministic. A scan also drops the entry's own output file.

**Changed.** The predecessor excluded by directory name at any depth, so a peer at `src/hooks/` also hid `src/utils/hooks/legacy.ts` from the parent. Monorepos make name collisions common. Use path-rooted exclusion (`peer_excluded_subtrees`, exact paths under the source root) for peer boundaries. Keep name-based `exclude_dirs` for user configuration, documented as a component match.

## Diagnostics

`{ level: error | warn | info, message, file? }`. Rendered as `[level] [file: ]message`. Codes and structured fields are added in [04](04-cycles-and-diagnostics.md#diagnostic-model).

## Result shapes

`generate` returns one result per entry: `file`, `content`, `changed`, `export_count`, `diagnostics`. `verify` returns `file`, `in_sync`, `diff`, `missing_exports`, `extra_exports`, `diagnostics`. Wire names are camelCase.

Core result types do not derive `Serialize`. Wire shapes live in the output layer (suite convention; see [`AGENTS.md`](../../AGENTS.md)).

## Fixtures

Golden outputs the parity milestone must reproduce byte for byte. Layout: `fixtures/<name>/src/**`, optional `entries.json` and `skip.json`, goldens under `expected/`.

| Fixture | Tests | Expected (declaration format) |
| --- | --- | --- |
| `simple-package` | Three sibling files, values and types | `export { Button } from "./button";` / `export type { ButtonProps, ButtonSlots } from "./types";` / `export { clamp } from "./utils";` |
| `type-only-package` | A pure type file plus an enum file | `export { Status } from "./enums";` / `export type { Baz, Foo } from "./interfaces";` |
| `mixed-exports` | One file with a value component, an interface and an enum | `export { Comp, Size } from "./component";` / `export type { CompProps } from "./component";`. Modifier format: `export { Comp, type CompProps, Size } from "./component";` |
| `destructured-exports` | Destructuring and multiple declarators | Every bound name listed |
| `re-exports` | `export { Base as Alias } from "./base"` plus `export type { BaseProps }` in a facade | Names from `base` and the alias from `facade`, first-file-wins dedupe |
| `minimal-tsconfig` | Near-empty tsconfig | Defaults applied |
| `star-reexport` | Facade with `export * from "./helpers"` and its own export | Facade owns the helper names (it sorts before `helpers`), so `helpers` is dropped by dedupe |
| `function-overloads` | Three overload signatures plus implementation | One value export |
| `directory-modules` | Boundary detection at nested `index.tsx` files, plus directories without an index | One line per boundary or loose file, for example `export { PaymentIcon, PaypalIcon } from "./icons/functional/payments";` |
| `multi-entry-package` | Two entries plus a skip list, `stripInternal` on | Main barrel no longer re-exports the nested entry's files; `InternalCtx` is dropped |

New fixtures required by this spec are listed in [09-testing.md](09-testing.md#new-fixtures).
