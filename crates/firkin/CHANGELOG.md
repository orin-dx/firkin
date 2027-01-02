# orin-firkin

## 0.2.0

_2027-01-02 · [compare](https://github.com/orin-dx/firkin/compare/firkin@0.1.0...firkin@0.2.0)_

### Minor Changes

- **Barrels now follow each export to the declaration it names:** a name re-exported by several files is emitted once, from the file that declares it and with its declared kind, so a type re-exported without `type` stays `export type` and the barrel passes `isolatedModules`. ([#39](https://github.com/orin-dx/firkin/pull/39))

  - Files that re-export the same declaration, through `export { ... } from`, `import` then `export`, or `export *`, no longer raise `export.duplicate`, however their paths look.
  - A real clash is still reported for every file that loses, including clashes between an `index` file and its siblings, which the old path-based check hid.
  - A name two `export *` statements of one file bring in from different declarations is left out of that file, as JavaScript does, and warns `export.duplicate` on it with `first` and `second` fields. A named re-export of the name picks one and shadows both stars.
  - Library: `FileExports` gains `module`, the canonical path `ExportOrigin::module` names the file by.
- **One `generate` now leaves `verify` in sync when entries re-export each other's barrels, and `watch` rebuilds when any file a barrel read changes:** a peer barrel's exports come from its plan in the same run, not from the file on disk. ([#41](https://github.com/orin-dx/firkin/pull/41))

  - A source that re-exports a peer entry's barrel (`export * from "../ui"`) sees what that barrel is about to contain, even before the file exists. A second `generate` is no longer needed.
  - Barrels that would keep changing each other forever warn `plan.peers-unsettled`, naming the entries in `entries`.
  - A name that comes back to an entry around a cycle of peer barrels is re-exported from the member that declares it, with no `export.duplicate`.
  - `firkin watch` rebuilds when an `export *` target outside the entry directory changes, including one outside the project. Editing a file no barrel reads, such as a test file beside the sources, no longer triggers a rebuild. Adding, removing or renaming a source under an entry still does.
  - `verify` compares the existing barrel's export names with the names the plan emits.
  - Library: `EntryPlan` gains `inputs`, every path the plan read, and `export_names`; `AnalyzeContext` gains `peer_plans`, `AnalyzeOutput` gains `inputs` and `ScanResult` gains `directories`.
- **firkin suggests `"sideEffects": false` only when it is safe, and warns when the flag is set on code that has side effects:** following the hint no longer lets bundlers drop polyfills, CSS imports, registrations or global assignments. ([#55](https://github.com/orin-dx/firkin/pull/55))

  - The `derived.lazy-barrel` hint appears only when `package.json` has no `sideEffects` field and no module the barrels reach runs code at load time.
  - The new warning `package.side-effects-conflict` fires when `package.json` sets `"sideEffects": false` and a reached module runs code by design: a bare `import "./x"`, a top-level call or assignment, a decorator or a static block. `count` says how many and `files` lists them; list those files in a `sideEffects` array instead.
  - A binding such as `export const x = create()` withholds the hint but does not warn, since dropping it with its unused exports is what `false` asks for.
  - `"sideEffects": true` and a glob array are left alone: no hint, no warning.
  - The check is syntactic: any top-level statement other than an import with bindings, an export, a declaration, or a binding to a literal, function or `/* @__PURE__ */` call counts. Modules outside the project root are left to their own package.
  - **Library:** `EntryPlan::side_effect_modules` maps each reached module that may run code at load to a `LoadEffect` (`Possible` or `Certain`).
- **The `firkin` library exports only its consumer API, and diagnostic codes are a typed `DiagnosticCode` enum:** a misspelled code no longer compiles, and the public surface is what embedders such as the NAPI addon use. ([#42](https://github.com/orin-dx/firkin/pull/42))

  - The public items are `Session`, the `types`, `report` and `error` modules, and these root re-exports: `EntryOverride`, `ProjectOverrides`, `DefaultsToml`, `CommonSettingsToml`, `FileIoError`, `FileIoOp`, `canonicalize_best_effort`, `into_utf8_path`, `resolve_path`, `WorkspacePlanResult`, `resolve_execution_target`, `TargetRequest`, `ExecutionTarget`, `LoadedWorkspaceDefaults`, `FirkinError`, `Result` and, with the `cli` feature, `run_cli`.
  - The `analyzer`, `cli`, `config`, `file_io`, `generator`, `output`, `scanner`, `session`, `tsconfig`, `verify`, `watch` and `workspace` modules are no longer public; import the items above from the crate root. `firkin::cli::run` is now `firkin::run_cli`.
  - `Diagnostic::code` is a `DiagnosticCode`. `as_str`, `Display` and `FromStr` give and read the dotted form, and `DiagnosticCode::ALL` lists every code. `Diagnostic::new` takes a `DiagnosticCode` instead of a string.
  - JSON, TOON, text and NAPI output are unchanged: codes stay dotted strings such as `cycle.export-star`.

### Patch Changes

- **A long-lived session (watch, the NAPI addon, the Vite and Rolldown plugins) now gives the same barrels as a fresh run after you change `entries`, `strip_internal` or files:** the parse cache holds only what each file declares, and every entry's own barrel and `@internal` setting are applied on each run. ([#37](https://github.com/orin-dx/firkin/pull/37))

  - Moving an entry's barrel onto a file another module re-exports with `export *` no longer leaves that file's exports in the new barrel.
  - Switching `strip_internal` or planning several entries reuses one parse per file instead of parsing once per setting.
  - An `export *` of the entry's own barrel, which is never followed, is now counted as `own barrel` in `omittedExports`, the generate summary and `firkin explain`.
  - Renamed and deleted files no longer stay in the cache of a long-running watch or dev server.
- **A re-export that only an `export *` cycle could satisfy is now counted as `export * cycle`, not `own barrel`:** `omittedExports`, the generate summary and `firkin explain` now name the real reason. ([#44](https://github.com/orin-dx/firkin/pull/44))

  - The name is declared nowhere, so it stays out of the barrel as before; the `cycle.export-star` warning names the cycle.
  - A route that passes an `export *` of the entry's own barrel is still counted as `own barrel`.
- **A failing `--format toon` report now starts with an `error:` block, and TOON errors no longer print `exit_code:`:** an agent reading the text sees the failure without checking the exit status. ([#51](https://github.com/orin-dx/firkin/pull/51))

  - `generate`, `verify` and a workspace `explain` with an error diagnostic lead with `error: invalid_input` and the first error's `[code] message`. A `verify` with stale barrels leads with `error: conflict` and `message: <n> of <total> barrels are stale`. The report follows unchanged.
  - Fatal TOON errors drop the `exit_code:` line. The process exit status still carries it: `1`, or `2` for usage and config errors.
- **`firkin watch` no longer misses files written while it starts watching a directory:** a file saved at startup, or into a workspace package while `watch` is picking that package up, now lands in the barrel without a second edit. ([#40](https://github.com/orin-dx/firkin/pull/40))

  - After it starts watching new directories, `watch` scans once more one debounce window later. That scan prints a report only when it changes a barrel or clears an error.

## 0.1.0

_2027-01-01_

### Minor Changes

- **Initial release of `firkin` (`frk`):** tsconfig-aware, monorepo-aware TypeScript barrel generator built in Rust on OXC, shipping as a standalone CLI, NAPI-RS Node addon, and Vite/Rolldown plugins. ([#9](https://github.com/orin-dx/firkin/pull/9))

  - Reads `tsconfig.json` (including `extends`, `${configDir}`, `paths`, `moduleResolution`, and `stripInternal`) and emits explicit `export` and `export type` declarations compatible with `verbatimModuleSyntax` and `isolatedModules`, with the right specifier extensions for `NodeNext`, `Bundler`, and `CommonJS`.
  - Detects monorepos (`pnpm-workspace.yaml`, npm/yarn/bun workspaces, `.moon/workspace.yml`) automatically and shares one parse cache and resolver across packages.
  - Detects `export *` cycles and barrel self-imports with configurable severity (`--cycles warn|error|off`), and refuses to overwrite handwritten non-barrel files unless `--force` is passed.
  - Ships `firkin` (and its short alias `frk` via npm and Cargo) with `generate`, `verify` (`--check`), `explain`, `watch`, `init`, and `schema` commands in `text`, `json`, and `toon` output formats, plus `@orin-dx/firkin` NAPI bindings and Vite/Rolldown plugins.
- **Entry names in config are checked, and `explain` shows where every setting came from:** a typo in `skip` or `[entry.<name>]` stops the run with the closest entry name, and the tsconfig path and `enabled` are listed with their source. ([#31](https://github.com/orin-dx/firkin/pull/31))

  - A `skip` name or `[entry.<name>]` table that names no entry is `firkin::config::unknown_entry` (exit code `2`), with a "did you mean" hint and the list of entries.
  - In a `--workspace` run, a `--skip` name only has to be an entry of one project; a project without it skips nothing. A name that no project has is still `firkin::config::unknown_entry`. When a project fails to plan, the names are not checked and a `workspace.skip-unchecked` warning lists them.
  - `--skip` and plugin `skip` replace the file's `skip` list; `skip: []` clears it.
  - `explain` lists `tsconfig` and `enabled` as settings with their source (CLI flag, plugin option, `firkin.toml`, workspace `[defaults]`, or `default` for the nearest `tsconfig.json`), in text and JSON, and in TOON for a single project; the workspace TOON summary lists projects without settings.
- firkin is published on crates.io as `orin-firkin`: `cargo install orin-firkin` installs the `firkin` and `frk` binaries. ([#22](https://github.com/orin-dx/firkin/pull/22))

  crates.io has no scopes and the name `firkin` belongs to an unrelated project, so the package carries the org prefix. The library is still imported as `firkin`.
- **`export default` is counted, not silently dropped:** a member file's default export is never lifted into a barrel, and each one now shows as `export default` in the summary's `exports left out` count. ([#21](https://github.com/orin-dx/firkin/pull/21))

  **Breaking:** the generate summary has a new `omittedExports` field in JSON and TOON output, `firkin explain` adds an `omit` setting row and an `omittedExports` count, and the text summary appends `N exports left out (...)` when any were. Scripts that match the exact old output need updating.
- **`scan.empty-tsconfig-match` is a warning:** when `tsconfig.json` leaves an entry with no files to export, `firkin` warns, so an empty barrel written over a public index does not go unnoticed. ([#17](https://github.com/orin-dx/firkin/pull/17))

  - The message names the fields that selected nothing: `files` when the config lists only `files`, `include`/`exclude` when it has no `files`, and all three when it has both.
- **Barrels follow `package.json` `exports`:** with no `firkin.toml`, each `exports` subpath that maps to a barrel source becomes an entry. ([#21](https://github.com/orin-dx/firkin/pull/21))

  - A subpath whose source declares its own exports (`./hash` mapping to `src/hash.ts`) is published as written: firkin never writes it, it stays in the barrel that contains it, and `entries.module-target` (info) names it.
  - Wildcard subpaths (`./*`) report `entries.unmapped` at `info`, since they expose files directly.
  - A subpath behind any condition maps: `types`, `import` and `default` first, then `require`, `node` or any other condition in key order.
  - A `null` subpath, or one whose conditions are all `null`, is an exclusion and is skipped without a diagnostic.
  - Two subpaths that map to the same source (`.` and `./index.js`) give one entry, named after the shorter key.
  - Explicit entries (`--entry`, plugin `entries`) replace the entries `exports` implies, unless `entries = "package-json"` asks for both.
  - `firkin init` no longer writes an `[entries]` table for entries `exports` already defines, and the workspace root config it writes no longer sets `[workspace] entries = "config"`.

  **Breaking:** a package with `exports` used to get only `src/index.ts`; it now gets one barrel per mapped barrel subpath. To keep the old behavior, set `entries = "config"` in `firkin.toml` (or under `[workspace]` or `[defaults]`), or `workspace: { entries: "config" }` in the plugin options.
- **Files under `internal/` and `_`-prefixed files or directories are left out of barrels:** the built-in `exclude` is now `["**/internal/**", "**/_*", "**/_*/**"]`, counted as `internal/ or _-prefixed path` in the summary and in `firkin explain`. The default is matched below each entry's source directory, so an entry rooted inside `internal/` or a `_` directory keeps its files. ([#21](https://github.com/orin-dx/firkin/pull/21))

  **Breaking:** these files used to be exported. To include them, set `exclude = []` (or your own list, which replaces the default) in `firkin.toml`, or `exclude: []` in the plugin options.
- **`omit` leaves named exports out of every barrel:** list export names in `omit = ["legacyHelper"]` in `firkin.toml` or under `[defaults]`, or pass `omit` in the plugin options. ([#21](https://github.com/orin-dx/firkin/pull/21))

  - Each left-out export is counted as `omit` in the summary.
  - A name no barrel entry exports warns `config.unmatched-omit`, so a typo never passes silently. Names under workspace `[defaults]` are not checked per member, since one member not exporting a shared name is expected.
- **`@internal` exports are left out by default:** barrels no longer publish exports marked `/** @internal */`, whatever `compilerOptions.stripInternal` says, and the summary counts them. ([#21](https://github.com/orin-dx/firkin/pull/21))

  **Breaking:** `strip_internal` used to follow `tsconfig.json` `stripInternal` (default `false`); it now defaults to `true` and no longer reads tsconfig. To keep `@internal` exports, set `strip_internal = false`, pass `--no-strip-internal`, or set `stripInternal: false` in the plugin options.
- **`generate` no longer writes through symlinks, onto another entry's file, or over a barrel with an empty one:** three ways a run could silently damage files outside its job now stop with an error before anything is written. ([#29](https://github.com/orin-dx/firkin/pull/29))

  - **Symlinked directories:** an entry whose directory resolves outside the project root, for example a `src` symlink pointing elsewhere, is `firkin::config::entry_escape` (exit code 2) in `generate`, `verify` and `explain`.
  - **Case-only collisions:** two entries whose outputs differ only by case (`src/a/index.ts` and `src/A/index.ts`) or reach one directory through a symlink are `firkin::workspace::output_collision`, within one project as well as across workspace projects.
  - **Empty barrels:** when an entry matches no exports and the existing barrel has exports, `generate` refuses with `firkin::write::empty_barrel` instead of emptying it. This usually means the tsconfig file set matched nothing, as with a `files`-only tsconfig. Pass `--force` to write the empty barrel.
  - Writes are flushed to disk before the rename, and new barrels get mode `0o666` minus your umask instead of a fixed `0o644`.

  **Library:** `FirkinError` gains an `EmptyBarrel` variant; `OutputCollision` gains `first_entry` and `second_entry` fields and names both entries in its message; `EntryPathEscapesRoot` gains a `resolved` field, so a symlink escape names where the path lands.
- Joined the `firkin` group at this version.

### Patch Changes

- **Faster `generate` on large packages, most of all when files import Node builtins:** a 10,000-file package whose files import `node:fs` and `path` now costs about a quarter of the CPU it did, the same as one without those imports. ([#27](https://github.com/orin-dx/firkin/pull/27))

  - An unresolvable builtin or package import no longer throws away every cached module lookup.
  - Resolved paths and file reads take fewer system calls: about 25% less CPU on 10,000 plain files and 37% fewer instructions on es-toolkit.
  - Generated barrels do not change.
- **No `export.duplicate` for one declaration reached twice:** when two member files re-export the same original declaration (`compat.ts` re-exporting `./array/chunk`), firkin keeps the first and reports nothing. Two different declarations with one name still warn, and the first file in path order still wins. ([#21](https://github.com/orin-dx/firkin/pull/21))
- **Deep `export *` chains, deep `extends` chains and deeply nested sources no longer crash `firkin`:** repository content can no longer abort the CLI, `watch`, the Node addon or a dev server with a stack overflow. ([#28](https://github.com/orin-dx/firkin/pull/28))

  - An `export *` chain of any length is followed to its end. Before, a chain of about 1,000 files aborted the process.
  - Each file is parsed once per run, so a long chain whose files are all scanned plans in milliseconds instead of seconds.
  - A source nested about 20,000 parentheses deep parses instead of aborting.
  - A tsconfig `extends` chain of more than 64 configs is now the error `firkin::tsconfig::extends_depth`, naming the config that starts the chain. Referenced projects' chains are checked too. Before, a chain of about 1,800 configs aborted the process.

