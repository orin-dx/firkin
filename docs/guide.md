# firkin Guide

Practical reference for installing, configuring, and running `firkin` in single packages, monorepos, CI, and bundlers.

## Install

**npm / pnpm** (includes the `firkin` and `frk` CLI binaries plus the Vite and Rolldown plugins; requires Node `>= 22`):

```bash
npm install -D @orin-dx/firkin
# or
pnpm add -D @orin-dx/firkin
```

**Standalone native binary** (no Node required) via [proto](https://titon.dev/proto) — add to `.prototools` and run `proto install firkin`:

```toml
[plugins.tools]
firkin = "https://raw.githubusercontent.com/orin-dx/firkin/main/proto/firkin.toml"
```

**Cargo** (builds from source; installs `firkin` and `frk`):

```bash
cargo install orin-firkin
```

Prebuilt archives (`firkin-<target>.tar.gz`) are also published on [GitHub Releases](https://github.com/orin-dx/firkin/releases).

**Supported platforms:** macOS (`arm64`, `x64`) and Linux glibc `>= 2.28` (`x64`, `arm64`). Windows is not supported.

## Zero-config defaults

Running `firkin` with no `firkin.toml` reads your nearest `tsconfig.json` and `package.json`:

- **Source extensions:** scans `.ts`, `.tsx`, `.mts`, and `.cts` files under each entry's source directory.
- **File set:** matches `tsconfig.json` `files`, `include`, and `exclude` (through `extends` chains, array `extends`, and `${configDir}`), plus `outDir` and `declarationDir` exclusions, intersected with the entry source directory.
- **Built-in exclusion floor:** excludes file names containing `.test.`, `.stories.`, or `.spec.`, and files ending with `.d.ts`, `.d.mts`, or `.d.cts`.
- **Default ignored directories:** skips `node_modules`, `.git`, `.svn`, `.hg`, `dist`, `build`, `out`, `target`, `.cache`, `.turbo`, `.moon`, `.next`, `.nuxt`, `.vite`, and `coverage` (unless an entry's scan root explicitly points inside one).
- **Import specifiers:** under `moduleResolution: "nodenext"`, `"node20"`, `"node18"`, or `"node16"` with `"type": "module"`, writes `./button.js` (`.mjs` for `.mts`, `.cjs` for `.cts`, and `./icons/payments/index.js` for directory modules). Under `bundler`, CommonJS, or default `esnext`, writes `./button`.
- **Convention-internal files:** files under an `internal/` directory and `_`-prefixed files or directories are left out (`exclude` default `["**/internal/**", "**/_*", "**/_*/**"]`), counted as `internal/ or _-prefixed path`. Set `exclude = []` (or your own list) to include them.
- **`@internal` stripping:** on by default, whatever `compilerOptions.stripInternal` says; `strip_internal = false` keeps them. Left-out exports are counted in the summary.
- **`export default`:** never lifted into a barrel; each one is counted as `export default`.
- **Entries:** when `package.json` has `exports`, each subpath that maps to a barrel source is an entry. A subpath whose source declares its own exports (`src/hash.ts` with `export function hash`) is an implementation module: it is published as written, never overwritten, and stays a member of the barrel that contains it (`entries.module-target` info). Without `exports`, the entry is `index = "src/index.ts"`. `[entries]` or `entries = "config"` overrides this.
- **Duplicates:** a name that two files export from the same original declaration (`compat.ts` re-exporting `./array/chunk`) is one binding: it is not reported, and the barrel re-exports it from the declaring file, with the declaration's kind. A real clash still warns `export.duplicate` and the first file in path order wins, unless it exports only a type and a later one a value. A name that two `export *` statements of one file bind to different declarations is left out of that file, as in JavaScript, and warns `export.duplicate` on it.
- **Overwrite safety:** inspects existing barrel files with OXC and refuses to overwrite hand-written non-barrel code, or to replace a barrel that has exports with an empty one, unless `--force` is passed. Empty `export {};` files are treated as valid barrels.
- **Write containment:** an entry path must stay inside the project root lexically and after symlinks resolve, and no two entries may write the same file (compared case-insensitively).

Run `firkin explain` anytime to inspect every derived value and its source, or `firkin explain <file>` to see why a specific file is included or excluded.

## Interactive setup (`firkin init`)

`firkin init` inspects your project first and asks only about choices `tsconfig.json` cannot answer (multiple tsconfigs, confirming or skipping entries discovered from `package.json#exports`, `directory-modules` when nested `index.ts(x)` files exist, and cycle severity). It writes only non-default overrides to `firkin.toml`.

For CI or coding agents, run `firkin init --yes` to accept detected defaults non-interactively.

## Configuration (`firkin.toml`)

All keys are optional. Unknown keys, invalid enum values, and entry names in `skip` or `[entry.<name>]` that match no entry are errors with suggestions rather than silent defaults.

```toml
tsconfig = "tsconfig.build.json"   # default: nearest tsconfig.json
type_format = "declaration"        # declaration | modifier
strip_internal = true              # default: true; false keeps @internal exports
specifier_extension = "auto"       # auto | none | js | ts
cycles = "warn"                    # warn | error | off
follow = "never"                   # never | workspace: follow a bare `export *` into another workspace package
header = true                      # prepend `// Generated by firkin. Do not edit.`
exclude = ["**/__fixtures__/**"]   # project-relative globs; default leaves out internal/ and _-prefixed paths
omit = ["legacyHelper"]            # export names left out of every barrel; unknown names warn
skip = ["generated"]               # entry names owned by another tool (still enforce peer boundaries)
enabled = true                     # false disables generation and verification for this project

[entries]
index = "src/index.ts"
server = "src/server/index.ts"
"icons/brands" = "src/icons/brands/index.ts"

[entry.index]
depth = "directory-modules"        # recursive | shallow | directory-modules
exclude_dirs = ["internal"]        # directory-name match at any depth

[workspace]
entries = "config"                 # config | package-json (default: package-json when exports exist)

[defaults]                         # workspace root firkin.toml only
cycles = "error"
```

Precedence: CLI flags (or plugin options) > project `firkin.toml` > workspace root `[defaults]` > `tsconfig.json` > `package.json` > built-in default.

`[defaults]` in a workspace root `firkin.toml` accepts ten keys: `tsconfig`, `type_format`, `strip_internal`, `specifier_extension`, `cycles`, `follow`, `header`, `exclude`, `omit`, and `entries`. `follow` has no CLI flag or plugin option; plugins read it from `firkin.toml`.

Lists replace, they never merge. `exclude` and `omit` in a project `firkin.toml` replace the `[defaults]` list, and an `exclude` or `skip` CLI flag, or an `exclude`, `omit` or `skip` plugin option, replaces the file's list. With `skip = ["icons"]` in `firkin.toml`, `firkin generate --skip server` skips only `server`; to skip both, pass `--skip icons --skip server`.

### Editor completion (Taplo / VS Code)

Generate the Draft 2020-12 JSON Schema and point `firkin.toml` at it:

```bash
firkin schema > firkin.schema.json
```

```toml
#:schema ./firkin.schema.json
```

## Multi-entry peer boundaries and `directory-modules`

When a package defines multiple entries (`index` at `src/index.ts` and `hooks` at `src/hooks/index.ts`), `firkin` computes path-rooted peer boundaries automatically:

- Files under `src/hooks/` are excluded from `src/index.ts`.
- Sibling directories with the same basename (`src/utils/hooks/`) remain included in `src/index.ts`.
- Entries listed in `skip` are not written, but still protect their subtree from parent barrels.

In `directory-modules` mode, scanning stops at any subdirectory containing `index.tsx`, `index.ts`, `index.mts`, or `index.cts` (`index.tsx` preferred) and exports that module boundary rather than flattening its internal files.

## Barrel-induced cycle diagnostics

`firkin` reports cycles that barrels create (leaving general import cycles to `oxlint`'s `import/no-cycle`):

1. **`cycle.export-star`:** a loop encountered while following transitive `export *` chains, printed once per distinct cycle with the full chain.
2. **`cycle.barrel-self-import`:** a file inside a barrel's territory importing its own barrel. Runtime imports are `warn` (or `error` when `cycles = "error"`); erased `import type` statements are `info`.
3. **`cycle.peer-barrel-import`:** a file importing a sibling peer barrel within the same package.

## Monorepo and moon

Run from the workspace root or pass `--workspace` (`--all`):

```bash
firkin generate --workspace
firkin verify --workspace
```

When you run `firkin` at a workspace root (`.moon/workspace.yml`, `pnpm-workspace.yaml`, or root `package.json` with `workspaces`) that has no `src/` directory or `[entries]` of its own, workspace mode activates automatically. All discovered projects run in one process sharing a single parse cache and per-tsconfig resolver cache.

### Workspace discovery rules

- **Workspace markers:** checked in priority order: `.moon/workspace.yml`, `pnpm-workspace.yaml`, then root `package.json` `workspaces`.
- **Member selection:** when `.moon/workspace.yml` (`projects` list or key-to-path map), `pnpm-workspace.yaml` (`packages`), or `package.json` (`workspaces`) declares member globs, discovery respects those patterns (including negation globs); otherwise it walks the tree skipping default ignored directories.
- **Which packages run:** a directory with `package.json` and `tsconfig.json` (or a `firkin.toml` pointing to a custom tsconfig) is included when it has a `firkin.toml` (unless `enabled = false`), when root `firkin.toml` defines `[defaults]`, or when it passes the library heuristic (has `src/index.ts`/`src/index.tsx` or `package.json` `exports`, `main`, `module`, `types`, or `typings`). Apps without a barrel opt out cleanly with `enabled = false`.
- **`export *` of another package:** with `follow = "workspace"`, `export * from "@acme/types"` lists that package's names when the specifier resolves, through the package manager's link and the member's `exports` or a tsconfig `paths` alias, to its source outside `node_modules`. The package's files become inputs, so watch and the plugins rebuild and `verify` fails when it changes. Its own barrel comes from its plan in a `--workspace` run and from disk in a single-project run; a barrel reached through `exports` must exist on disk (commit generated barrels, or use a `paths` alias). A `.d.ts` build output is not followed. The default, `follow = "never"`, warns `star.unresolved`.
- **Entries from `package.json#exports`:** zero-config `firkin` derives entries from `exports` when present and falls back to `src/index.ts` otherwise. `entries = "config"` (per project, under `[workspace]`, or under `[defaults]`) turns that off. `firkin init` shows the derived entries and writes no `[entries]` table unless you deselect some.

### moon tasks

Add `.moon/tasks/typescript.yml`:

```yaml
tasks:
  barrels:
    command: firkin
    args: [generate]
    inputs: ["src/**/*", "tsconfig*.json", "firkin.toml", "package.json"]
    outputs: ["src/index.ts"]
    options: { runInCI: false }
  barrels-check:
    command: firkin
    args: [verify]
    inputs: ["src/**/*", "tsconfig*.json", "firkin.toml", "package.json"]
```

## Bundler plugins (Vite and Rolldown)

`@orin-dx/firkin` ships prebuilt NAPI-RS bindings alongside Vite and Rolldown plugins that share a process-lifetime `Session` cache:

```ts
// vite.config.ts
import { defineConfig } from "vite";
import { firkinPlugin } from "@orin-dx/firkin/vite-plugin";

export default defineConfig({
  plugins: [firkinPlugin({ cycles: "error" })],
  build: { lib: { entry: "src/index.ts" } },
});
```

```ts
// rolldown.config.ts
import { defineConfig } from "rolldown";
import { firkinRolldownPlugin } from "@orin-dx/firkin/rolldown-plugin";

export default defineConfig({
  input: "src/index.ts",
  plugins: [firkinRolldownPlugin()],
});
```

Plugins inherit entry points from `build.lib.entry` (via `config` and `configResolved` in Vite) or `input` (in Rolldown) when `entries` is not configured in options or `firkin.toml`. Plugins generate off the main thread (`generateAsync`) and rebuild only when a change can matter: an edit to a file the last run read (a source, an `export *` target anywhere, a config file), or a new or removed source under a scanned directory. Editing a test file or a README is quiet. A burst of events runs at most two generates. Self-edits to generated barrels are ignored, and the build fails when error-level diagnostics fire. At a workspace root with no `src/`, the plugins run every member, as the CLI does.

### Plugin options (`FirkinOptions`)

| Option | Type | Notes |
| --- | --- | --- |
| `cwd` | `string` | Project root directory (defaults to Vite `root` or `process.cwd()`) |
| `config` | `string` | Explicit path to `firkin.toml` |
| `tsconfig` | `string` | Explicit path to `tsconfig.json` |
| `typeFormat` | `"declaration" \| "modifier"` | Type export syntax |
| `stripInternal` | `boolean` | `false` keeps `@internal` exports (default `true`) |
| `specifierExtension` | `"auto" \| "none" \| "js" \| "ts"` | Relative specifier extension style |
| `cycles` | `"warn" \| "error" \| "off"` | Barrel cycle severity |
| `header` | `boolean` | Prepend `// Generated by firkin. Do not edit.` |
| `force` | `boolean` | CLI/plugin option only (not a `firkin.toml` key); overrides the non-barrel overwrite guard |
| `verbose` | `boolean` | Include `derived.*` info diagnostics in returned `diagnostics` |
| `enabled` | `boolean` | Set `false` to disable generation |
| `exclude` | `string[]` | Project-relative exclude globs (replaces the inherited list and the `internal/`/`_` default) |
| `omit` | `string[]` | Export names left out of every barrel |
| `skip` | `string[]` | Entry names skipped while keeping peer boundaries (replaces `firkin.toml` `skip`) |
| `entries` | `Record<string, string>` | Explicit entry map; overrides `firkin.toml` `[entries]` |
| `entry` | `Record<string, { depth?, excludeDirs? }>` | Per-entry `depth` (`"recursive" \| "shallow" \| "directory-modules"`) and `excludeDirs` |
| `workspace` | `{ entries?: "config" \| "package-json" }` | Maps to `[workspace] entries` in `firkin.toml`; `"config"` turns off entries from `package.json` `exports` |

## CI verification, explain, and agent output

`firkin verify` (or `firkin generate --check`) writes nothing and exits `1` if any barrel is stale or any error-level diagnostic fires (`0` when clean, `2` on usage or config error).

Stale verify output:

```text
$ firkin verify
stale src/index.ts
  + Tooltip
  - OldButton
help: firkin generate to update
```

GitHub Actions CI check:

```yaml
- name: Verify barrels
  run: npx firkin verify --workspace
```

`firkin explain` prints resolved settings (including the tsconfig path, `exclude`, `enabled`, and per-entry `depth`), the source of each, and any file diagnostics; `firkin explain <path>` answers why a single file is included or excluded:

```text
$ firkin explain
tsconfig: tsconfig.json (extends tsconfig.base.json) (default)
type_format: declaration (default)
strip_internal: true (default)
specifier_extension: js (tsconfig (moduleResolution=nodenext with package.json type="module"))
cycles: warn (default)
follow: never (default)
header: true (default)
exclude: **/__fixtures__/** (firkin.toml)
omit: none (default)
enabled: true (default)
entries: index=src/index.ts (default)
files: 14 matched, 3 excluded (default floor (test/story/spec/.d.ts) 2, firkin.toml exclude 1)
exports: 3 left out (@internal 2, export default 1)
```

```text
$ firkin explain src/button.test.tsx
file: src/button.test.tsx
status: excluded (default floor (test/story/spec/.d.ts))
detail: button.test.tsx
```

For coding agents, `--format toon` emits bounded, counted TOON via [michi](https://github.com/orin-dx/michi), and `--format json` / `--format toon` render structured errors on failure:

```text
$ firkin --format toon
barrels[2]{file,status,exports}:
  src/index.ts,wrote,12
  src/server.ts,unchanged,4
summary:
  written: 1
  unchanged: 1
  skipped: 3
```

## CLI reference

Both `firkin` and its short alias `frk` accept the same subcommands and flags.

### Subcommands

| Command | Purpose |
| --- | --- |
| `firkin generate` (default) | Generate barrels and atomically write only those whose LF-normalized content changed (`--check` aliases `verify`) |
| `firkin verify` | Verify barrels against disk using OXC without writing |
| `firkin explain [PATH]` | Print resolved settings with provenance, or explain one file |
| `firkin watch` | Regenerate when a file a barrel read changes, including `export *` targets outside the entry directory, or when a source file is added or removed under an entry (`--debounce-ms`, default `75`) |
| `firkin init [--yes]` | Inspect project and write a minimal `firkin.toml` (`-y` / `--yes` skips prompts) |
| `firkin schema` | Print Draft 2020-12 JSON Schema for `firkin.toml` |

### Flags

| Flag | Applies to | Meaning |
| --- | --- | --- |
| `--cwd <dir>` | `generate`, `verify`, `explain`, `watch`, `init` | Project directory (default: current directory) |
| `--workspace` / `--all` | `generate`, `verify`, `explain`, `watch` | Run across all discovered workspace projects |
| `--root <dir>` | `generate`, `verify`, `explain`, `watch` | Explicit workspace root override |
| `--config <path>` | `generate`, `verify`, `explain`, `watch` | Explicit `firkin.toml` path |
| `--tsconfig <path>` | `generate`, `verify`, `explain`, `watch` | Explicit `tsconfig.json` path |
| `--entry <name=path>` | `generate`, `verify`, `explain`, `watch` | Add or override an entry (repeatable) |
| `--skip <name>` | `generate`, `verify`, `explain`, `watch` | Skip an entry while keeping its peer boundary (repeatable; replaces `firkin.toml` `skip`) |
| `--type-format <declaration\|modifier>` | `generate`, `verify`, `explain`, `watch` | Type export syntax |
| `--strip-internal` / `--no-strip-internal` | `generate`, `verify`, `explain`, `watch` | Leave out or keep `@internal` exports (default: leave out) |
| `--specifier-extension <auto\|none\|js\|ts>` | `generate`, `verify`, `explain`, `watch` | Specifier extension style |
| `--cycles <warn\|error\|off>` | `generate`, `verify`, `explain`, `watch` | Cycle diagnostic severity |
| `--header` / `--no-header` | `generate`, `verify`, `explain`, `watch` | Include or omit the generated header comment |
| `--force` | `generate`, `watch`, `init` | Overwrite non-barrel targets and replace a non-empty barrel with an empty one (or overwrite an existing `firkin.toml` in `init`) |
| `--check` | `generate` | Verify without writing (alias for `firkin verify`) |
| `--debounce-ms <ms>` | `watch` | Debounce window after the last file change (default `75`) |
| `--yes` / `-y` | `init` | Accept detected defaults non-interactively |
| `--format <text\|json\|toon>` | `generate`, `verify`, `explain`, `watch` | Output format (default `text`) |
| `--limit <n>` | `generate`, `verify`, `explain`, `watch` | Maximum rows before truncating with a counted hint (default `50`) |
| `--verbose` | `generate`, `verify`, `explain`, `watch` | Show inferred settings and parse/cache telemetry |
| `--quiet` | `generate`, `verify`, `explain`, `watch` | Print errors only |

## Troubleshooting diagnostics

| Code / Error | Why it happened | How to fix it |
| --- | --- | --- |
| `NonBarrelTarget` (`firkin::write::non_barrel_target`) | The target barrel file contains hand-written statements besides exports, comments, or `export {};`. | Move the hand-written code into a sibling module, add the entry name to `skip`, or pass `--force` once to replace it. |
| `UnknownEntry` (`firkin::config::unknown_entry`) | A `skip` name or `[entry.<name>]` table names no entry. | Fix the name (the error suggests the closest entry), declare the entry under `[entries]`, or remove the reference. |
| `EmptyBarrel` (`firkin::write::empty_barrel`) | The entry matched no exports, and the existing barrel has some. Usually the tsconfig file set matched no scanned files, as with a `files`-only tsconfig. | Run `firkin explain` to see why files were excluded and fix `files`/`include`; pass `--force` if an empty barrel is intended. |
| `EntryPathEscapesRoot` (`firkin::config::entry_escape`) | An entry output path leaves the project root, lexically (`../x.ts`) or through a symlinked directory such as `src` pointing elsewhere. Exit code 2. | Point the entry at a path inside the project, or replace the symlink with a real directory. |
| `OutputCollision` (`firkin::workspace::output_collision`) | Two entries, in one project or two, write the same file. Paths are compared after resolving symlinks and folding case, so `src/a/index.ts` and `src/A/index.ts` collide. | Give each entry a distinct output path. |
| `cycle.export-star` | Two or more files form a recursive `export *` loop (`a.ts -> b.ts -> a.ts`). | Replace one of the `export *` statements with explicit named re-exports or break the shared dependency into a leaf module. |
| `cycle.barrel-self-import` | A file inside an entry's territory imports its own barrel (`../index`). | Import the target sibling module directly (`./theme`) instead of going through the barrel, or use `import type` if only types are needed. |
| `export.duplicate` | Two scanned files export the same name for different declarations; the first file in sorted path order wins (a value beats a type). Re-exports of one declaration are not reported. Also: two `export *` statements in one file bring in the same name from different declarations, so the name is left out of that file. | Rename one export, exclude the unwanted file via `exclude` or `tsconfig.json`, list the name in `omit`, or mark internal helpers with `/** @internal */`. |
| `star.unresolved` | A file contains `export * from "<pkg>"` where `<pkg>` is a package in `node_modules`, a workspace package under `follow = "never"`, or a workspace package whose `exports` point at a `.d.ts` build output. | For a workspace package, set `follow = "workspace"` and point its `exports` `types` condition at source (or add a `paths` alias). Otherwise replace `export *` with explicit named re-exports so `firkin` can list them. |
| `star.missing-target` | A relative or alias `export * from "./missing"` target does not exist on disk. | Fix the broken import path or remove the stale re-export. |
| `export.specifier-collision` | Two source files map to the same generated module specifier (for example `foo.ts` and `foo.tsx` under extensionless or `.js` output). | Rename or remove one of the colliding files, or switch to `specifier_extension = "ts"`. |
| `export.unsupported-assignment` | A file uses CommonJS `export = ...`, which cannot be re-exported as named ESM exports. | Convert the module to ESM `export` declarations, or exclude it in `firkin.toml`. |
| `entries.unmapped` | With entries from `package.json`, an `exports` subpath could not be mapped unambiguously back to a `.ts`/`.tsx` source file (`warn`), or is a wildcard subpath that exposes files directly (`info`). | Declare explicit paths under `[entries]` in `firkin.toml` or align `outDir`/`rootDir` in `tsconfig.json`. Wildcards need no action. |
| `entries.module-target` | A `package.json` `exports` subpath maps to a file that declares its own exports, so it is published as written and not generated. | No action. To make it a barrel, move its code into sibling modules. |
| `config.unmatched-omit` | A name in the project's `omit` is not exported by any file of any barrel entry (workspace `[defaults]` names are not checked per member). | Remove it or fix the spelling. |
| `plan.peers-unsettled` | Entries re-export each other's barrels in a way that never settles: each pass adds a name to one barrel that removes one from the other, usually through an `export *` that becomes ambiguous. The barrels are from the last pass; the run is still deterministic. | Re-export the names you mean by name instead of through `export *`, or import source modules directly instead of the peer barrel. |

## Migrating from barrelsby, ctix, or barrelify

1. **Remove the old tool and config:** uninstall `barrelsby`, `ctix`, or `barrelify` and delete `.barrelsby.json`, `.ctirc`, or `// AUTO-BARREL` comments.
2. **Generate minimal config:** run `firkin init` (or skip it entirely if a single `src/index.ts` matches your package). Most `include`/`exclude` and extension settings already come from `tsconfig.json`.
3. **Replace existing barrels once:** run `firkin`. If an existing `src/index.ts` contains hand-written statements that trigger `NonBarrelTarget`, move that logic into a sibling module or run `firkin --force` once to replace it cleanly.
4. **Update CI and bundler hooks:** replace the old generation check in CI with `firkin verify` (or `firkin verify --workspace` in monorepos), and optionally add `firkinPlugin()` or `firkinRolldownPlugin()` for automatic dev updates.
