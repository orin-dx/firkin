# 05. Monorepo and moon

## Integration model

Same decision as `callisto` ([its ADR 0006](https://github.com/orin-dx/callisto)): one native binary, no moon WASM extension. moon tasks call `firkin` like any tool, and proto installs it through a plugin. firkin's only moon awareness is treating a `.moon/` directory as a workspace-root marker and skipping it during discovery.

Reasons carried over from that ADR: a WASM extension duplicates the command surface, forces moon-only seams into the core, adds a second release artifact, and pulls wasmtime into the dependency tree. None of that buys firkin anything a CLI task cannot do.

## Workspace discovery

`firkin generate --workspace` (or `--all`) finds projects from the workspace root.

1. Find the root: walk up from the current directory to the first directory containing `.moon/workspace.yml`, `pnpm-workspace.yaml`, or a `package.json` with `workspaces`. `--root` overrides.
2. Walk the tree with the `ignore` crate (respects `.gitignore`), skipping the default deny directories.
3. A project is a directory with a `package.json` and a `tsconfig.json`, and either a `firkin.toml` or a workspace default that enables it.
4. Sort projects by path. Output order is the sort order, never walk order.

Open question 3: read moon's `projects` globs from `.moon/workspace.yml` instead of walking. `callisto` walks, and a walk works for pnpm and npm workspaces with no moon, so walking is the default. Revisit if the walk is slow on large repos.

## One process, many projects

Per-project work runs in parallel. All projects share:

- the parse cache ([02](02-baseline-behavior.md#parse-cache)), so a shared `types` package parsed for one project is not parsed again for the next;
- one `oxc_resolver` instance per tsconfig, cached by path.

Results are grouped per project and reported in sorted order. One failing project does not stop others. The exit code is 1 if any project is stale or has an error-level diagnostic.

## Cross-package star re-exports

`export * from "@scope/ui"` where `@scope/ui` is a workspace package:

| Policy | Behavior |
| --- | --- |
| `follow = "never"` (default) | Warn `star.unresolved`; names omitted |
| `follow = "workspace"` | Resolve the package through the workspace (tsconfig `paths`, `references`, or `package.json` `exports` mapped back to source), parse its entry, and include its names |

Default is `never`. Following another package's source couples one barrel's content to another package's barrel, so a change there makes this package stale. When `workspace` is on, `verify` accounts for it: the other package's files are dependencies in the cache entry, so a change invalidates correctly. The spike for mapping `exports` back to source is in [10](10-implementation-plan.md#m6-monorepo).

## Entries from package.json

Optional: when `firkin.toml` has no `[entries]`, derive them from `package.json` `exports`, `main`, `module` and `types`.

- Map each built path (`./dist/server.js`) back to a source path using tsconfig `outDir` and `rootDir` (`./src/server.ts`).
- If a mapping is ambiguous or the source file is missing, do not guess: warn `entries.unmapped` and list the unmapped export keys.
- The default entry when nothing maps is `index` at `src/index.ts`.

This is a convenience with a precision cost. It ships in M6 behind `entries = "package-json"`, off by default.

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
- Two projects never write the same output path. Detected up front; error `workspace.output-collision` naming both.

## Watch

`firkin watch` runs the pipeline on file changes under any entry territory, using the `notify` crate with a debounce. It keeps the parse cache for the process lifetime, which is the only stateful mode besides the NAPI addon. No daemon, no persisted index (suite principle: stateless runs).

## Out of scope

- Other workspace tools (Nx, Turborepo, Bazel) until demanded. The discovery function sits behind a small trait so a second provider is additive.
- Language ecosystems besides TypeScript.
