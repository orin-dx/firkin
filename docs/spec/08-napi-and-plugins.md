# 08. NAPI and plugins

## Crates and packages

```
crates/firkin          library and CLI (feature `cli`)
crates/firkin-napi     cdylib, the only crate allowed `unsafe` at the FFI edge (no CLI deps)
packages/firkin        npm: plugins, NAPI loader, thin launcher for the native `firkin` bin
packages/firkin/npm/*  platform packages (`.node` addon + native `firkin` binary)
```

`unsafe_code` is `deny` workspace-wide. `napi-derive` injects `#[allow(unsafe_code)]` in its glue, which is why the workspace uses `deny` and not `forbid`.

The NAPI crate is separate from the library, as in `caliper` (`crates/binding`), so the library never depends on napi.

## NAPI boundary rules

1. Flat options object: primitives, strings, string lists, and maps of those. No JSON-string options.
2. One `TryFrom<NapiOptions>` for the library options. Every entry point uses it, so validation applies everywhere. An unrecognized enum string is an error naming the value. It is never mapped to a default (the predecessor mapped any unknown `typeFormat` to the default).
3. Every entry point runs inside the `contain_panic` helper, and so does an async task's work on the libuv pool, which `#[napi(catch_unwind)]` does not cover. A panic across the FFI edge in a long-lived dev server takes down the host process, so containment is load-bearing.
4. Errors reach JavaScript only as a resolved value or a proper `Error`. No opaque crash, no native panic message.
5. Every option the library reads has a test showing it changes output, and every option the binding accepts is read. This is the lesson of the predecessor's worst regression: a rename in the JS-to-Rust mapping hard-coded per-entry configuration to `None`, and plugin users' per-entry depth and excluded directories were silently ignored until output diverged. A property test over every option, asserting the output changes, is the guard.
6. Output crosses as JSON text or a plain object produced from wire types, never by serializing core types.

## Entry points

| Function | Returns |
| --- | --- |
| `generate(options)` | Results per entry (each with `exports`: every name the barrel emits, its `kind` and the canonical absolute member `file` the barrel re-exports it from, sorted by name bytes) plus summary counts, diagnostics, session stats, `root` (the directory entry paths are relative to), and `inputs`: every path the plans read (sources, scanned directories, configs including probed absent ones, peer barrels), absolute and sorted |
| `generateAsync(options)` | The same, as a `Promise`. Runs on the libuv thread pool so a dev server's event loop is not blocked; panics are contained in the task |
| `verify(options)` | Verify results per entry with `inSync`, diff, missing/extra exports, diagnostics, and stats |
| `explain(options, path?)` | Config provenance, resolved entries, excluded counts, and optional single-file decision |
| `clearCache()` | Clears the shared process-lifetime `ParseCache` and `ResolverCache` |

Stateless per call. A process-lifetime `Session` (`ParseCache` + `ResolverCache`) makes repeated calls from a dev server cheap. Targets (single project or workspace) are resolved by the same function the CLI uses. The CLI is not exposed through NAPI (`run(argv)` is omitted), keeping `crates/firkin-napi` free of CLI dependencies (`clap`, terminal formatting) and smaller to build and ship.

## npm packages

| Package | Contents |
| --- | --- |
| `@orin-dx/firkin` | `.` (types, `defineConfig` helper for plugin options), `./vite-plugin`, `./rolldown-plugin`, `./vitest`, `firkin` / `frk` bin launcher |
| `@orin-dx/firkin-darwin-arm64`, `-darwin-x64`, `-linux-arm64-gnu`, `-linux-x64-gnu` | Both the `.node` addon (for plugins) and the native `firkin` binary (for the CLI), as optional dependencies |

Shipping the native `firkin` binary in each `@orin-dx/firkin-<platform>` package alongside the `.node` addon eliminates Node startup overhead for CLI invocations and keeps `crates/firkin-napi` free of CLI dependencies (resolves [open question 6](11-research-and-decisions.md#open-questions)).

Targets match the sibling repos' macOS and Linux four-target set. The loader resolves the platform package with `createRequire`, checks the exported functions (`generate`, `generateAsync`, `verify`, `explain`, `clearCache`) exist, and throws an error that names the missing package and the fix. The `firkin` / `frk` bin launcher (`packages/firkin/bin/firkin.mjs`) also honors `FIRKIN_BIN` to point directly at a local or custom binary path. A conformance test uses the same lookup function as production.

Build with `tsdown`. `engines.node` requires `>=22`. Releases go through Callisto (`.github/workflows/callisto-release.yml`), which coordinates the platform packages under `packages/firkin/npm/*`.

Peer dependencies: `vite >=5` and `rolldown >=1.0.0-beta.1` (both optional).

## Plugin options

The options object has the same keys as `firkin.toml`, camelCased ([06](06-config.md#plugin-options-shape)). It overrides the file per key.

## Vite plugin

Name `firkin`, `enforce: "pre"`.

- `config` and `configResolved`: read `root` and `build.lib.entry`. Normalize `build.lib.entry` into low-precedence fallback entries (`defaultEntries`): a string becomes `{ index }`; an array becomes `{ index, entry1, entry2, ... }`; a record passes through.
- `configureServer`: keep the dev server reference and subscribe to watcher `add` and `unlink` events so creating or deleting a source file in an input directory regenerates barrels immediately.
- `buildStart`: run generate, log results, invalidate changed barrels in the module graph, and fail the build when error-level diagnostics fire (such as `cycles = "error"` or parse errors). No-op invalidation when there is no server (build mode).
- `handleHotUpdate`: refresh the server reference (some hosts skip `configureServer`), return early unless the changed file is an input of the last result, otherwise schedule generate and invalidate.
- Relevance is the last result's `inputs`: a changed file that is an input; an added or removed TypeScript source under an input directory; an added or removed config file (`tsconfig*.json`, `firkin.toml`, `package.json`) in a directory at or above an input. Creates under directories the scanner skips are not relevant. Self-edits to generated barrel outputs are ignored unless the barrel is removed. Before the first result, every change is relevant. At a workspace root the result also carries `unplannedRoots`, `memberParentDirs` and `workspaceMarkers`: a source or config event under a member that failed to plan, any event on a marker, and a config file created or removed in a package under a member directory are relevant.
- Runs are coalesced: at most one `generateAsync` is in flight; events during a run mark one follow-up run.
- `invalidateChangedBarrels` invalidates the modules of each result with `changed: true`, so the next import serves fresh content without waiting on the file watcher.

## Rolldown plugin

Name `firkin`.

- `buildStart` (`order: "pre"`): normalize `input` the same way. If nothing relevant changed since the last run, return.
- `watchChange`: set a pending flag only when the change is relevant by the Vite rule above, reading `create`, `update` or `delete` from the second argument. Vite config edits, README changes and downstream consumers never set it.
- The pending flag starts true, so the first build always runs.
- Snapshot the flag, clear it, run generate. If generate throws (or fails on error diagnostics), restore the snapshot so the next `buildStart` retries.

Input matching lives in `packages/firkin/src/relevance.ts`; logging and coalesced execution in `packages/firkin/src/controller.ts`. Both plugins share them.

## Vitest import rewrite

`firkinVitestPlugin(options, hooks)` from `./vitest` returns two plugins: the Vite plugin above, and `firkin:vitest-imports`, a normal-order `transform` that runs after TypeScript is stripped and before Vitest hoists `vi.mock`. It keeps the entry `exports` of the last generate result, and only when `process.env.VITEST` was set when the plugin was created.

- For each static `import { ... } from` whose specifier resolves to a barrel, each name becomes an import from the `file` its `exports` entry names, grouped per file in first-use order. The name is the barrel's export name, never the declaring binding's local name: `const inner = 1; export { inner as answer }` is importable as `answer` only.
- The replacement keeps the declaration's line count, and the transform returns `map: null`.
- The barrel import is kept, and counted per file in one `firkin: kept N barrel imports in <file> (<reason> <n>, ...)` line on stdout, when it has a namespace or default specifier (`namespace`, `default`), names an export of kind `type` (`type`), names something the barrel does not export (`unknown-name`), has no specifiers (`bare`), has import attributes (`attributes`), or the file calls `vi.mock` / `vi.doMock` with a literal or `import()` of the barrel, under the global `vi`/`vitest` or any alias imported from `"vitest"` (`mocked`).
- A barrel that any of the projects' `setupFiles` mocks keeps its imports in every test file (`mocked`): a setup-file mock applies to every test. Setup files are scanned as text for a `mock(` / `doMock(` call naming a literal specifier, under any callee name; over-matching only keeps more imports. An unreadable setup file keeps every barrel and warns.
- A barrel whose nearest `package.json` does not declare `"sideEffects": false` is never rewritten: skipping it would skip its member files' side effects. The first import found warns once per barrel on stderr.
- Only test files are transformed: files a Vitest project's `include`/`exclude` (and `includeSource`) select, through `configureVitest` and `TestProject.matchesTestGlob`, outside `node_modules`, not virtual. Under plain Vite with `VITEST` set, where `configureVitest` never runs, the default names `*.{test,spec}.{js,ts,...}` stand in. A module under test keeps its barrel imports, so a test's `vi.mock` of the barrel still reaches it. Dynamic `import()` and `export ... from` of a barrel are left as written.

- Vitest's `fsModuleCache` keys a transformed module by its own content, config and plugin names. Through `defineCacheKeyGenerator`, each test file's key also carries a SHA-256 of every barrel's export map, `sideEffects` gate and `package.json` path, and the setup files' contents, so a later run re-rewrites after any of them changes. A test file asked for before the first generate returns `false` and is not cached. Non-test files add nothing to their key.

Measured on a 500-module barrel with 30 Vitest 5.1 files importing one to three names each (`.scratch` spike, macOS arm64): summed collect time 22 to 156 s without the rewrite, 0.8 to 5.5 s with it; wall time 2.0 to 9.9 s against 0.7 to 1.0 s; modules loaded per test file 500 against 1 to 5; v8 coverage 501 files at 16.8% lines against 51 files at 54.2%.

## Plugin tests

Both unit tests (mocked native loader) and real bundler end-to-end tests (`vite` and `rolldown`) cover: plugin shape; `config`/`configResolved` entry normalization for string, array, record and absent input; options forwarded verbatim; logging; input relevance for edits, creates and removes; `add`/`unlink` and `handleHotUpdate` gating; coalescing (a burst of 500 events runs at most two generates); error-diagnostic build failure; build mode with no server; and throw-restore behavior.

## Logging

`firkin: updated src/index.ts (42 exports)` for changed barrels, then diagnostics by level (`error` and `warn` to stderr, `info` to stdout). The plugin renders from the same wire types as the CLI's JSON output.
