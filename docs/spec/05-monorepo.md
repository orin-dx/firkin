# 05. Monorepo and moon

## Integration model

Same decision as `callisto` ([its ADR 0006](https://github.com/orin-dx/callisto)): one native binary, no moon WASM extension. moon tasks call `firkin` like any tool, and proto installs it through a plugin. firkin's only moon awareness is treating a `.moon/` directory as a workspace-root marker and skipping it during discovery.

Reasons carried over from that ADR: a WASM extension duplicates the command surface, forces moon-only seams into the core, adds a second release artifact, and pulls wasmtime into the dependency tree. None of that buys firkin anything a CLI task cannot do.

## Workspace discovery

`firkin generate --workspace` (or `--all`) finds projects from the workspace root. Running `firkin` at a workspace root directory that has no `src/` directory auto-enables `--workspace`.

1. Find the root: walk up from the current directory to the first directory containing `.moon/workspace.yml`, `pnpm-workspace.yaml`, or a `package.json` with `workspaces`. `--root` overrides.
2. Discover candidate directories: when `pnpm-workspace.yaml` (`packages`) or `package.json` (`workspaces`) declares member globs, expand and filter by those globs (honoring negation patterns such as `!packages/internal/**`); otherwise walk the tree with the `ignore` crate (respects `.gitignore`), skipping the default deny directories.
3. A candidate directory with both `package.json` and `tsconfig.json` is included when it has a `firkin.toml` (unless `enabled = false`), when root `firkin.toml` defines `[defaults]`, or when it passes the library heuristic (`src/index.ts`/`src/index.tsx` or `package.json` `exports`, `main`, or `module`). Skipped projects are reported via `workspace.skipped-projects`.
4. Sort projects by path. Output order is the sort order, never walk order.

## One process, many projects

Per-project work runs in parallel inside one unified `Session`. All projects share:

- `ParseCache` of policy-free facts ([02](02-baseline-behavior.md#parse-cache)), so a shared `types` package parsed for one project is not parsed again for the next;
- `ResolverCache`, holding one `oxc_resolver` instance per tsconfig path.

Results are grouped per project and reported in sorted order. One failing project does not stop others. The exit code is 1 if any project is stale or has an error-level diagnostic.

## Cross-package star re-exports

`export * from "@scope/ui"` where `@scope/ui` is a workspace package:

`follow` decides ([ADR 0007](../adr/0007-follow-star-re-exports-into-workspace-packages.md), Proposed):

- `follow = "never"` (default): firkin warns `star.unresolved`, says `follow = "workspace"` would follow it, and omits the package's names.
- `follow = "workspace"`: firkin follows the specifier when the project's resolver finds it, after symlinks, at a source file outside every `node_modules` directory: a member linked by the package manager through its `package.json` `exports`, or a tsconfig `paths` alias. The barrel lists those names, re-exported through the local file that holds the `export *`. A declaration file (`.d.ts`) is the member's build output: it is not followed, and `star.unresolved` says to point the member's `exports` `types` condition at source or add a `paths` alias. A package installed from a registry stays in `node_modules` and is never followed.

Following another package couples this barrel to that package's source. Every file of it the walk reads is an input of the entry, so `firkin watch` and the plugins rebuild when one changes and `firkin verify` fails when the barrel falls behind. An `export *` loop through two packages is `cycle.export-star`, as inside one.

When the followed file is another member's barrel, a `--workspace` run reads it from that member's plan in the same run, not from disk: projects that follow workspace packages or read another member's barrel are replanned against the other members' plans until they settle, and take the inputs of the barrels they read. One `generate --workspace` leaves every barrel in sync, except that a member barrel reached only through `exports` and not on disk yet is followed from the next run (the resolver cannot resolve a missing `exports` target; `star.unresolved` says so, and a `paths` alias avoids it). A bare specifier under `follow = "never"` never reaches another member's barrel. A single-project run reads the other barrel from disk. Barrels that never settle get `plan.peers-unsettled`.

## Entries from package.json

When nothing sets `entries`, a `package.json` with an `exports` field defines the entries ([ADR 0004](../adr/0004-barrels-follow-declared-export-intent.md)). `main`, `module` and `types` are used only when opted in with `entries = "package-json"`.

- Map each built path (`./dist/server.js`) back to a source path using tsconfig `outDir` and `rootDir` (`./src/server.ts`).
- If a mapping is ambiguous or the source file is missing, do not guess: warn `entries.unmapped` and list the unmapped export keys. A wildcard subpath (`./utils/*`) exposes files directly and has no barrel, so it is `info`.
- A subpath whose source file exists and declares its own exports (`export function`, `export const`, a local `export { x }`, `export default`) is an implementation module, published as written. It is not an entry: never written, no peer boundary, and its file stays an ordinary member of the barrel that contains it. Info `entries.module-target` names it. When every subpath is a module, the project has no entries.
- The default entry when nothing maps is `index` at `src/index.ts`.

Precedence: an explicit `[entries]` map wins, then an explicit mode (`entries = "config" | "package-json"` per project, `[workspace] entries` or `[defaults] entries` at the workspace root, `workspace: { entries }` in JS/plugins), then the `exports` default. `entries = "config"` restores `src/index.ts` for a package with `exports`.

## moon tasks

Add one inherited task file in the consuming workspace, `.moon/tasks/typescript.yml`, so every TypeScript project gets both tasks:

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

Notes:

- `outputs` must list every barrel a project writes. A project with several entries overrides the task in its own `moon.yml`.
- `moon ci` runs `barrels-check`. Developers run `moon run :barrels` or rely on the Vite or Rolldown plugin.
- Tag-based opt-in (`tags: [barrels]`) selects projects without a per-project `firkin.toml`.
- The workspace-wide form (`firkin verify --workspace`) is faster than N task launches. Offer both and document the trade-off: per-task caching in moon against one process with a shared cache.

Distribution for proto users: a TOML plugin pointing at GitHub release assets, as `callisto` does. Targets: macOS arm64 and x86_64, Linux arm64 and x86_64 (glibc). The plugin cannot verify checksums until releases publish `.sha256` assets, so firkin releases publish them from the first release.

## Project boundaries

Peer-entry exclusion ([02](02-baseline-behavior.md#entries-and-peer-boundaries)) applies inside one project. Across projects:

- A project's scan never enters a nested project's directory (a directory with its own `package.json` and `tsconfig.json`). Skipped with an info line naming it.
- No two entries write the same file, within a project or across projects. Two outputs collide when their whole canonical paths match after case folding. The whole path is folded, not only the file name, because canonicalization cannot fold case for directories that do not exist yet. So `src/a/index.ts` and `src/A/index.ts` collide on every file system, Linux included. Detected up front before any writes; raises fatal `FirkinError::OutputCollision` (`firkin::workspace::output_collision`, exit code 1) naming the output path and both entries.
- Write containment is checked against each project's own root, never the workspace root ([02](02-baseline-behavior.md#writer)).

## Watch

`firkin watch` runs the pipeline when a changed path is one of the last plan's inputs ([02](02-baseline-behavior.md#facts-and-policy)), or a new file appears in an input directory, using the `notify` crate with a debounce. It keeps the parse cache for the process lifetime, which is the only stateful mode besides the NAPI addon. No daemon, no persisted index (suite principle: stateless runs).

## Out of scope

- Other workspace tools (Nx, Turborepo, Bazel) until demanded. The discovery function sits behind a small trait so a second provider is additive.
- Language ecosystems besides TypeScript.
